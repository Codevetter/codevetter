import AppHealth
import Foundation
import Observation

public struct CodeVetterAppHealthConfiguration: Equatable, Sendable {
  public static let endpointInfoKey = "AppHealthEndpoint"
  public static let publicKeyInfoKey = "AppHealthNativePublicKey"

  public let endpoint: URL
  public let publicKey: String

  public init?(bundle: Bundle = .main) {
    guard
      let endpointValue = bundle.object(forInfoDictionaryKey: Self.endpointInfoKey) as? String,
      let endpoint = URL(string: endpointValue),
      let publicKey = bundle.object(forInfoDictionaryKey: Self.publicKeyInfoKey) as? String
    else { return nil }
    self.init(endpoint: endpoint, publicKey: publicKey)
  }

  public init?(endpoint: URL, publicKey: String) {
    guard
      endpoint.scheme?.lowercased() == "https",
      endpoint.host != nil,
      publicKey.range(of: "^ahk_native_[a-f0-9]{64}$", options: .regularExpression) != nil
    else { return nil }
    self.endpoint = endpoint
    self.publicKey = publicKey
  }
}

@MainActor @Observable
public final class CodeVetterAppHealth {
  private static let preferenceKey = "shareCodeVetterAppHealthSessions"
  private let configuration: CodeVetterAppHealthConfiguration?
  private let defaults: UserDefaults
  private let transport: (any AppHealthTransport)?
  private var foreground = false
  private var closed = false
  private var session: ForegroundSession?

  public private(set) var sharingEnabled: Bool
  public var configured: Bool { configuration != nil }

  public convenience init(bundle: Bundle = .main) {
    self.init(configuration: CodeVetterAppHealthConfiguration(bundle: bundle), defaults: .standard)
  }

  init(
    configuration: CodeVetterAppHealthConfiguration?,
    defaults: UserDefaults,
    transport: (any AppHealthTransport)? = nil
  ) {
    self.configuration = configuration
    self.defaults = defaults
    self.transport = transport
    sharingEnabled = configuration != nil && defaults.bool(forKey: Self.preferenceKey)
  }

  @discardableResult
  public func setSharingEnabled(_ enabled: Bool) -> Task<Void, Never>? {
    guard !closed, configured, sharingEnabled != enabled else { return nil }
    sharingEnabled = enabled
    let stopped = enabled ? nil : stopSession()
    defaults.set(enabled, forKey: Self.preferenceKey)
    if enabled { setForeground(foreground) }
    return stopped
  }

  public func setForeground(_ active: Bool) {
    guard !closed else { return }
    foreground = active
    guard sharingEnabled, let configuration else { return }
    if active, session == nil {
      session = ForegroundSession(configuration: configuration, transport: transport)
    }
    session?.setActive(active)
  }

  @discardableResult
  public func close() -> Task<Void, Never>? {
    closed = true
    return stopSession()
  }

  private func stopSession() -> Task<Void, Never>? {
    let stopped = session?.stop()
    session = nil
    return stopped
  }
}

@MainActor
private final class ForegroundSession {
  private let gate: ForegroundTransport
  private let updates: AsyncStream<Bool>.Continuation
  private let worker: Task<Void, Never>

  init?(
    configuration: CodeVetterAppHealthConfiguration,
    transport: (any AppHealthTransport)?
  ) {
    let gate = ForegroundTransport(underlying: transport ?? AppHealthURLSessionTransport())
    guard let client = try? AppHealthClient(
      endpoint: configuration.endpoint, publicKey: configuration.publicKey, transport: gate
    ) else { return nil }

    let (states, updates) = AsyncStream<Bool>.makeStream(bufferingPolicy: .bufferingNewest(1))
    self.gate = gate
    self.updates = updates
    worker = Task {
      for await active in states {
        guard !Task.isCancelled else { break }
        await client.setActive(active)
      }
      await client.close()
    }
  }

  func setActive(_ active: Bool) {
    guard gate.isActive != active else { return }
    gate.isActive = active
    updates.yield(active)
  }

  func stop() -> Task<Void, Never> {
    gate.isActive = false
    worker.cancel()
    updates.finish()
    return worker
  }
}

@MainActor
private final class ForegroundTransport: AppHealthTransport {
  private let underlying: any AppHealthTransport
  var isActive = false

  init(underlying: any AppHealthTransport) {
    self.underlying = underlying
  }

  func send(_ request: URLRequest) async throws -> AppHealthResponse {
    // The pinned SDK retries the serialized batch, so each network attempt must check current consent.
    guard isActive else { return AppHealthResponse(statusCode: 403) }
    return try await underlying.send(request)
  }
}
