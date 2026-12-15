import AppHealth
@testable import CodeVetterFeature
import Foundation
import Testing

private actor AppHealthRecorder: AppHealthTransport {
  private(set) var bodies: [Data] = []
  private let holdFirstResponse: Bool
  private var firstResponse: CheckedContinuation<AppHealthResponse, Never>?

  init(holdFirstResponse: Bool = false) {
    self.holdFirstResponse = holdFirstResponse
  }

  func send(_ request: URLRequest) async throws -> AppHealthResponse {
    bodies.append(request.httpBody ?? Data())
    if holdFirstResponse, bodies.count == 1 {
      return await withCheckedContinuation { firstResponse = $0 }
    }
    return AppHealthResponse(statusCode: 202)
  }

  func rejectFirst() {
    firstResponse?.resume(returning: AppHealthResponse(statusCode: 503))
    firstResponse = nil
  }

  func waitForRequests(_ count: Int) async throws -> [Data] {
    for _ in 0..<200 {
      if bodies.count >= count { return bodies }
      try await Task.sleep(for: .milliseconds(10))
    }
    return bodies
  }
}

@MainActor @Suite("CodeVetter App Health")
struct CodeVetterAppHealthTests {
  @Test("an unconfigured build cannot enable sharing")
  func missingConfigurationStaysInert() throws {
    let name = "CodeVetterAppHealthTests.\(UUID())"
    let defaults = try #require(UserDefaults(suiteName: name))
    defer { defaults.removePersistentDomain(forName: name) }
    let telemetry = CodeVetterAppHealth(configuration: nil, defaults: defaults)

    telemetry.setSharingEnabled(true)
    telemetry.setForeground(true)

    #expect(telemetry.configured == false)
    #expect(telemetry.sharingEnabled == false)
    #expect(telemetry.close() == nil)
  }

  @Test("a configured app sends only foreground presence after opt-in")
  func requiresExplicitForegroundConsent() async throws {
    let name = "CodeVetterAppHealthTests.\(UUID())"
    let defaults = try #require(UserDefaults(suiteName: name))
    defer { defaults.removePersistentDomain(forName: name) }
    let recorder = AppHealthRecorder()
    let telemetry = CodeVetterAppHealth(
      configuration: try configuration(), defaults: defaults, transport: recorder
    )

    telemetry.setForeground(true)
    #expect(telemetry.sharingEnabled == false)
    #expect(await recorder.bodies.isEmpty)
    telemetry.setForeground(false)
    telemetry.setSharingEnabled(true)
    #expect(await recorder.bodies.isEmpty)
    telemetry.setForeground(true)

    let bodies = try await recorder.waitForRequests(1)
    let data = try #require(bodies.first)
    let json = try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
    #expect(json["active"] as? Bool == true)
    #expect((json["events"] as? [Any])?.isEmpty == true)
    #expect((json["logs"] as? [Any])?.isEmpty == true)
    #expect(UUID(uuidString: json["session_id"] as? String ?? "") != nil)
    await telemetry.close()?.value
    telemetry.setForeground(false)
    telemetry.setForeground(true)
    #expect(telemetry.close() == nil)
    #expect(await recorder.bodies.count == 1)
  }

  @Test("withdrawal blocks retries from the old client even after opting back in")
  func withdrawalClosesTheOldTransport() async throws {
    let name = "CodeVetterAppHealthTests.\(UUID())"
    let defaults = try #require(UserDefaults(suiteName: name))
    defer { defaults.removePersistentDomain(forName: name) }
    let recorder = AppHealthRecorder(holdFirstResponse: true)
    defer { Task { await recorder.rejectFirst() } }
    let telemetry = CodeVetterAppHealth(
      configuration: try configuration(), defaults: defaults, transport: recorder
    )

    telemetry.setForeground(true)
    telemetry.setSharingEnabled(true)
    let first = try await recorder.waitForRequests(1)
    #expect(first.count == 1)
    let stopped = try #require(telemetry.setSharingEnabled(false))
    #expect(telemetry.sharingEnabled == false)
    telemetry.setSharingEnabled(true)
    let restarted = try await recorder.waitForRequests(2)
    #expect(restarted.count == 2)

    await recorder.rejectFirst()
    await stopped.value
    await telemetry.close()?.value
    let sent = await recorder.bodies
    #expect(sent.count == 2)
    let sessionIDs = try sent.compactMap {
      (try JSONSerialization.jsonObject(with: $0) as? [String: Any])?["session_id"] as? String
    }
    #expect(Set(sessionIDs).count == 2)
  }

  private func configuration() throws -> CodeVetterAppHealthConfiguration {
    try #require(
      CodeVetterAppHealthConfiguration(
        endpoint: URL(string: "https://collector.example")!,
        publicKey: "ahk_native_" + String(repeating: "a", count: 64)
      )
    )
  }
}
