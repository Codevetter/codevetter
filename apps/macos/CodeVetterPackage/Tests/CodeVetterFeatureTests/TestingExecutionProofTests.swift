import AppKit
import SwiftUI
import Testing

@testable import CodeVetterFeature

@Suite
struct TestingExecutionProofTests {
  @Test
  func ciRunnerCancellationIsVisibleAsAnAllocationOutcome() throws {
    let job = try JSONDecoder().decode(
      GitHubCIJob.self,
      from: Data(#"{"id":17,"name":"macOS","status":"completed","conclusion":"cancelled","runner_name":""}"#.utf8))
    #expect(job.outcome == "No runner assigned")
  }

  @Test
  func onlyCompleteChangeInputsStartAutomaticTracking() {
    let range = TestingExecutionContext(repositoryPath: "/repo", changeKind: .range, change: "main...")
    let complete = TestingExecutionContext(repositoryPath: "/repo", changeKind: .range, change: "main...HEAD")
    let incompletePR = TestingExecutionContext(
      repositoryPath: "/repo", changeKind: .pullRequest, change: "https://github.com/org/repo/pull")
    let pr = TestingExecutionContext(
      repositoryPath: "/repo", changeKind: .pullRequest, change: "https://github.com/org/repo/pull/483")
    #expect(!range.available)
    #expect(complete.available)
    #expect(!incompletePR.available)
    #expect(pr.available)
  }

  @MainActor
  @Test
  func renderRepositoryChecksWithDogfoodReceipts() throws {
    guard let output = ProcessInfo.processInfo.environment["CODEVETTER_CHECKS_CAPTURE_DIR"]
    else { return }
    let folder = URL(fileURLWithPath: output)
    let decoder = JSONDecoder()
    let plan = try decoder.decode(
      VerificationReceipt.self, from: Data(contentsOf: folder.appending(path: "dogfood-plan.json")))
    let tests = try decoder.decode(
      VerificationReceipt.self, from: Data(contentsOf: folder.appending(path: "dogfood-tests.json")))
    let ci = try decoder.decode(
      GitHubCIReceipt.self, from: Data(contentsOf: folder.appending(path: "dogfood-ci.json")))
    #expect(plan.source.headSha == tests.source.headSha)
    #expect(ci.source.headSha == tests.source.headSha)
    let context = TestingExecutionContext(
      repositoryPath: plan.repoPath, changeKind: .range, change: plan.source.input)
    let card = TestingExecutionView(context: context, plan: plan, tests: tests, ci: ci)

    for width: CGFloat in [980, 1_180, 1_440] {
      let host = NSHostingView(
        rootView: card.frame(maxWidth: 760)
          .frame(maxWidth: .infinity, maxHeight: .infinity)
          .background(EvidenceStyle.canvas)
          .preferredColorScheme(.dark))
      host.appearance = NSAppearance(named: .darkAqua)
      host.frame = NSRect(x: 0, y: 0, width: width, height: 720)
      host.layoutSubtreeIfNeeded()
      host.displayIfNeeded()
      try captureHost(host, at: folder.appending(path: "repository-checks-\(Int(width)).png"))
    }
  }
}
