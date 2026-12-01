import SwiftUI

struct TestingExecutionContext: Hashable {
  let repositoryPath: String
  let changeKind: TrexChangeKind
  let change: String

  var available: Bool {
    guard !repositoryPath.isEmpty else { return false }
    switch changeKind {
    case .range:
      let refs = change.replacingOccurrences(of: "...", with: "..")
        .components(separatedBy: "..")
      return refs.count == 2 && refs.allSatisfy { !$0.isEmpty }
    case .pullRequest:
      guard let url = URL(string: change), url.scheme == "https", url.host == "github.com" else {
        return false
      }
      let path = url.pathComponents
      return path.count == 5 && path[3] == "pull" && (UInt64(path[4]) ?? 0) > 0
    }
  }

  func request(source: VerificationSource? = nil) -> VerificationRequest {
    VerificationRequest(
      repositoryPath: repositoryPath, change: change,
      task: "Run relevant repository tests", expectedSource: source,
      changeKind: changeKind, testsOnly: true
    )
  }
}

struct RepositoryTestSelection: Codable, Sendable {
  let candidate: EvidenceScopeCandidate?
}

struct PlannedBaseTest: Codable, Sendable {
  let target: VerificationTarget
}

enum GitHubCIAction: Sendable {
  case inspect(runID: UInt64?)
  case dispatch(head: String)
  case retry(head: String, runID: UInt64)

  var expectedHead: String? {
    switch self {
    case .inspect: nil
    case .dispatch(let head), .retry(let head, _): head
    }
  }

  var arguments: [String] {
    switch self {
    case .inspect(let id):
      ["inspect"] + (id.map { ["--run-id", String($0)] } ?? [])
    case .dispatch(let head):
      ["dispatch", "--expect-head", head]
    case .retry(let head, let id):
      ["retry", "--expect-head", head, "--run-id", String(id)]
    }
  }
}

struct GitHubCIReceipt: Decodable, Sendable {
  let schemaVersion: String
  let repoPath: String
  let repository: String
  let source: VerificationSource
  let testWorkflow: String?
  let dispatchWorkflow: String?
  let runs: [GitHubCIRun]
  let jobs: [GitHubCIJob]
  let jobsIssue: String?
  let jobsRunID: UInt64?
  let canRetry: Bool
  let actionRunID: UInt64?
  let actionIssue: String?

  var selectedRun: GitHubCIRun? { runs.first { $0.id == jobsRunID } }

  var refreshDelay: Duration {
    if runs.isEmpty || actionIssue != nil || runs.contains(where: { $0.status != "completed" }) {
      return .seconds(15)
    }
    return .seconds(60)
  }

  enum CodingKeys: String, CodingKey {
    case repository, source, runs, jobs
    case schemaVersion = "schema_version"
    case repoPath = "repo_path"
    case testWorkflow = "test_workflow"
    case dispatchWorkflow = "dispatch_workflow"
    case jobsIssue = "jobs_issue"
    case jobsRunID = "jobs_run_id"
    case canRetry = "can_retry"
    case actionRunID = "action_run_id"
    case actionIssue = "action_issue"
  }
}

struct GitHubCIRun: Decodable, Sendable {
  let id: UInt64
  let name: String
  let path: String
  let headSHA: String
  let headBranch: String?
  let requestedSHA: String?
  let event: String
  let status: String
  let conclusion: String?
  let runAttempt: Int
  let createdAt: String
  let runStartedAt: String?

  var evidenceHead: String { requestedSHA ?? headSHA }

  var eventLabel: String {
    switch event {
    case "workflow_dispatch": "Manual"
    case "pull_request": "Pull request"
    default: event.replacingOccurrences(of: "_", with: " ").capitalized
    }
  }

  var queueDelay: String? {
    let format = Date.ISO8601FormatStyle()
    guard runAttempt == 1, let runStartedAt,
      let start = try? format.parse(runStartedAt), let created = try? format.parse(createdAt),
      start >= created
    else { return nil }
    let seconds = Int(start.timeIntervalSince(created))
    return seconds >= 60 ? "\(seconds / 60)m \(seconds % 60)s" : "\(seconds)s"
  }

  enum CodingKeys: String, CodingKey {
    case id, name, path, event, status, conclusion
    case headSHA = "head_sha"
    case headBranch = "head_branch"
    case requestedSHA = "requested_sha"
    case runAttempt = "run_attempt"
    case createdAt = "created_at"
    case runStartedAt = "run_started_at"
  }
}

struct GitHubCIJob: Decodable, Identifiable, Sendable {
  let id: UInt64
  let name: String
  let status: String
  let conclusion: String?
  let runnerName: String?
  let steps: [GitHubCIStep]?

  var outcome: String {
    if conclusion == "cancelled", runnerName?.isEmpty != false { return "No runner assigned" }
    return (conclusion ?? status).replacingOccurrences(of: "_", with: " ").capitalized
  }

  enum CodingKeys: String, CodingKey {
    case id, name, status, conclusion, steps
    case runnerName = "runner_name"
  }
}

struct GitHubCIStep: Decodable, Sendable {
  let name: String
  let conclusion: String?
}

struct TestingExecutionView: View {
  let context: TestingExecutionContext
  let onOpenRun: (String) -> Void
  private let liveTracking: Bool
  @State private var runner = CodeVetterProcessRunner()
  @State private var ciRunner = CodeVetterProcessRunner()
  @State private var plan: VerificationReceipt?
  @State private var tests: VerificationReceipt?
  @State private var ci: GitHubCIReceipt?
  @State private var retryPending: (id: UInt64, attempt: Int)?
  @State private var issue: String?
  @State private var inProgress: String?
  @State private var operation: Task<Void, Never>?
  @State private var ciOperation: Task<Void, Never>?
  @State private var ciBusy = false
  @State private var ciIssue: String?
  @State private var historySource: String?
  @State private var historyIssue: String?

  init(
    context: TestingExecutionContext, plan: VerificationReceipt? = nil,
    tests: VerificationReceipt? = nil, ci: GitHubCIReceipt? = nil,
    onOpenRun: @escaping (String) -> Void = { _ in }
  ) {
    self.context = context
    self.onOpenRun = onOpenRun
    liveTracking = ci == nil
    _plan = State(initialValue: plan)
    _tests = State(initialValue: tests)
    _ci = State(initialValue: ci)
  }

  private var unavailable: Bool { !context.available || operation != nil }
  private var ciUnavailable: Bool { !context.available || ciBusy || ciOperation != nil }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack {
        PremiumFieldLabel("REPOSITORY CHECKS")
        Spacer()
        if let inProgress {
          ProgressView().controlSize(.small)
          Text(inProgress).font(.system(size: 11)).foregroundStyle(.secondary)
        }
      }
      localLane
      Divider()
      ciLane
      if let issue {
        Text(issue).font(.system(size: 11)).foregroundStyle(EvidenceStyle.failure)
          .fixedSize(horizontal: false, vertical: true)
      }
    }
    .padding(14)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(EvidenceStyle.surface, in: RoundedRectangle(cornerRadius: 9))
    .overlay { RoundedRectangle(cornerRadius: 9).stroke(EvidenceStyle.separator) }
    .accessibilityIdentifier("repository-checks")
    .task(id: retryPending?.id) {
      guard liveTracking, context.available else { return }
      do { try await Task.sleep(for: .milliseconds(500)) }
      catch { return }
      if plan == nil && operation == nil { planTests() }
      await watchCI()
    }
    .onDisappear {
      operation?.cancel()
      ciOperation?.cancel()
    }
  }

  private var localLane: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack {
        Text("Local tests").font(.system(size: 13, weight: .semibold))
        Spacer()
        HStack(spacing: 8) {
          Button("Plan tests", action: planTests).disabled(unavailable)
          Button("Run tests", action: runTests).disabled(unavailable || plan?.status != "ready")
          if let id = tests?.runID {
            Button("Open saved run") { onOpenRun(id) }
          }
        }
        .premiumSecondaryButton()
      }
      if let plan {
        Text("Commit \(plan.source.headSha.prefix(12))")
          .font(.system(size: 10, design: .monospaced)).foregroundStyle(.secondary)
        if tests == nil {
          if let test = plan.correctnessTarget {
            Text(test.target).font(.system(size: 11, design: .monospaced))
              .lineLimit(2).truncationMode(.middle)
          }
          ForEach(Array((plan.independentCorrectnessTargets ?? []).enumerated()), id: \.offset) { _, test in
            Label("Base test · \(test.target.target)", systemImage: "point.bottomleft.forward.to.point.topright.scurvepath")
              .font(.system(size: 10, design: .monospaced))
              .lineLimit(2).truncationMode(.middle)
          }
        }
        if let reason = plan.correctnessSelection?.candidate?.reason {
          Text("Selection · \(reason)").font(.system(size: 11)).foregroundStyle(.secondary)
        }
        if let limitation = plan.limitations.first {
          Text(limitation).font(.system(size: 11)).foregroundStyle(.secondary)
        }
      } else {
        Text("See which tests match this change before running them.")
          .font(.system(size: 11)).foregroundStyle(.secondary)
      }
      if let historyIssue {
        Text(historyIssue).font(.system(size: 11)).foregroundStyle(EvidenceStyle.warning)
      }
      if let tests, let feedback = LocalCheckFeedback(receipt: tests) {
        LocalCheckFeedbackView(feedback: feedback)
      } else if let stage = tests?.stages?.correctness {
        Text("Tests \(stage.status.replacingOccurrences(of: "_", with: " "))")
          .font(.system(size: 11, weight: .medium))
          .foregroundStyle(stage.status == "passed" ? EvidenceStyle.success : .secondary)
        if let limitation = stage.limitations.first {
          Text(limitation).font(.system(size: 11)).foregroundStyle(.secondary)
        }
      }
    }
  }

  private var ciLane: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack {
        Text("GitHub CI").font(.system(size: 13, weight: .semibold))
        Spacer()
        if ciBusy {
          ProgressView().controlSize(.small).accessibilityLabel("Refreshing GitHub CI")
        }
        HStack(spacing: 8) {
          Button(ci == nil ? "Load CI" : "Refresh CI") {
            fetchCI(.inspect(runID: ci?.actionRunID))
          }.disabled(ciUnavailable)
          if let ci, ci.runs.contains(where: { $0.id != ci.jobsRunID }) {
            Menu("Other runs") {
              ForEach(ci.runs.filter { $0.id != ci.jobsRunID }, id: \.id) { run in
                Button("\(run.name) · \(run.eventLabel) · \(run.conclusion ?? run.status)") {
                  fetchCI(.inspect(runID: run.id))
                }
              }
            }
            .disabled(ciUnavailable)
          }
          if let ci, let run = ci.selectedRun, ci.canRetry, retryPending == nil {
            Button("Retry failed jobs") { fetchCI(.retry(head: ci.source.headSha, runID: run.id)) }
              .disabled(ciUnavailable)
          }
        }
        .premiumSecondaryButton()
      }
      if let ciIssue {
        Text(ciIssue).font(.system(size: 11)).foregroundStyle(EvidenceStyle.warning)
          .fixedSize(horizontal: false, vertical: true)
      }
      if let ci {
        Text("\(ci.repository) · \(ci.source.headSha.prefix(12))")
          .font(.system(size: 10, design: .monospaced)).foregroundStyle(.secondary)
        if let plan, plan.source.resolvedRange != ci.source.resolvedRange {
          Text("CI and local tests show different source ranges.")
            .font(.system(size: 11)).foregroundStyle(EvidenceStyle.warning)
        }
        if let run = ci.selectedRun {
          ciRun(run, receipt: ci)
        } else if let issue = ci.actionIssue {
          Text(issue).font(.system(size: 11)).foregroundStyle(.secondary)
        } else {
          Text("No CI runs reported for this commit.")
            .font(.system(size: 11)).foregroundStyle(.secondary)
        }
        if let workflow = ci.dispatchWorkflow {
          HStack {
            Text(workflow).font(.system(size: 10, design: .monospaced))
            Spacer()
            Button("Run CI") { fetchCI(.dispatch(head: ci.source.headSha)) }
              .premiumSecondaryButton().disabled(ciUnavailable)
          }
        } else {
          Text("Declare a default-branch test workflow to enable Run CI.")
            .font(.system(size: 11)).foregroundStyle(.secondary)
        }
      } else {
        Text("GitHub runs load automatically for the selected change.")
          .font(.system(size: 11)).foregroundStyle(.secondary)
      }
    }
  }

  private func ciRun(_ run: GitHubCIRun, receipt: GitHubCIReceipt) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack {
        if let url = URL(string: "https://github.com/\(receipt.repository)/actions/runs/\(run.id)") {
          Link(run.name, destination: url).font(.system(size: 11, weight: .semibold))
        }
        Spacer()
        let status = run.conclusion ?? run.status
        StatusPill(
          label: status.replacingOccurrences(of: "_", with: " ").capitalized,
          color: status == "success" ? EvidenceStyle.success
            : (status == "failure" ? EvidenceStyle.failure : EvidenceStyle.warning))
      }
      if retryPending?.id == run.id {
        Text("GitHub accepted the retry. Waiting for the next attempt.")
          .font(.system(size: 11)).foregroundStyle(EvidenceStyle.warning)
      }
      Text("\(run.eventLabel) · Attempt \(run.runAttempt)" + (run.queueDelay.map { " · Started after \($0)" } ?? ""))
        .font(.system(size: 10)).foregroundStyle(.secondary)
      if let jobsIssue = receipt.jobsIssue {
        Text(jobsIssue).font(.system(size: 11)).foregroundStyle(EvidenceStyle.warning)
      }
      ForEach(receipt.jobs) { job in
        HStack {
          VStack(alignment: .leading, spacing: 2) {
            if let url = URL(string: "https://github.com/\(receipt.repository)/actions/runs/\(run.id)/job/\(job.id)") {
              Link(job.name, destination: url).lineLimit(1).truncationMode(.middle)
            }
            if let failed = job.steps?.first(where: { $0.conclusion == "failure" }) {
              Text(failed.name).foregroundStyle(EvidenceStyle.failure)
                .lineLimit(1).truncationMode(.middle)
            }
          }
          Spacer()
          Text(job.outcome).foregroundStyle(.secondary)
        }
        .font(.system(size: 11))
      }
    }
  }

  private func planTests() {
    plan = nil
    tests = nil
    historySource = nil
    start("Planning tests") {
      let result = try await runner.run(context.request(), preflight: true, onProgress: { _ in })
      try Task.checkCancellation()
      plan = result.receipt
      await restoreTests(for: result.receipt.source)
    }
  }

  private func runTests() {
    guard let plan, plan.status == "ready" else { return }
    tests = nil
    start("Running tests") {
      let result = try await runner.run(
        context.request(source: plan.source), preflight: false, onProgress: { _ in })
      try Task.checkCancellation()
      tests = result.receipt
    }
  }

  private func fetchCI(_ action: GitHubCIAction) {
    guard !ciUnavailable else { return }
    ciOperation = Task { @MainActor in
      defer { ciOperation = nil }
      await refreshCI(action)
    }
  }

  private func watchCI() async {
    while !Task.isCancelled {
      if !ciUnavailable {
        await refreshCI(.inspect(runID: ci?.actionRunID))
      }
      let delay: Duration = retryPending != nil ? .seconds(15) : (ci?.refreshDelay ?? .seconds(15))
      do { try await Task.sleep(for: ciIssue == nil ? delay : .seconds(60)) }
      catch { return }
    }
  }

  private func refreshCI(_ action: GitHubCIAction) async {
    guard !ciBusy else { return }
    ciBusy = true
    defer { ciBusy = false }
    do {
      let previousRange = ci?.source.resolvedRange
      if case .retry(_, let id) = action, let run = ci?.selectedRun, run.id == id {
        retryPending = (id, run.runAttempt)
      }
      var receipt = try await ciRunner.runGitHubCI(
        repositoryPath: context.repositoryPath, change: context.change, action: action)
      if case .inspect(.some) = action, let previousRange, previousRange != receipt.source.resolvedRange {
        receipt = try await ciRunner.runGitHubCI(
          repositoryPath: context.repositoryPath, change: context.change, action: .inspect(runID: nil))
      }
      try Task.checkCancellation()
      ci = receipt
      ciIssue = nil
      if previousRange != receipt.source.resolvedRange
        || receipt.runs.contains(where: { run in
          guard let retryPending, run.id == retryPending.id else { return false }
          return run.runAttempt > retryPending.attempt || run.status != "completed"
        })
      {
        retryPending = nil
      }
      if operation == nil {
        if let plan, plan.source.resolvedRange != receipt.source.resolvedRange {
          planTests()
        } else {
          await restoreTests(for: receipt.source, fromCI: true)
        }
      }
    } catch is CancellationError {
    } catch {
      if case .retry = action { retryPending = nil }
      if case .inspect = action, ci != nil {
        ciIssue = "CI refresh failed. Showing the last confirmed results."
      } else {
        ciIssue = error.localizedDescription
      }
    }
  }

  private func restoreTests(for source: VerificationSource, fromCI: Bool = false) async {
    let expected = source.resolvedRange
    guard historySource != expected else { return }
    do {
      let rows = try await runner.listRuns(repositoryPath: context.repositoryPath)
      try Task.checkCancellation()
      guard (plan?.source.resolvedRange ?? ci?.source.resolvedRange) == expected,
        !fromCI || operation == nil
      else { return }
      tests = rows.lazy.compactMap(\.localCheckReceipt).first {
        $0.source.resolvedRange == expected
          && $0.stages?.review.evidence.value(at: "reason")?.stringValue == "explicit_tests_only"
      }
      historySource = expected
      historyIssue = nil
    } catch is CancellationError {
    } catch {
      historyIssue = "Could not load saved repository tests."
    }
  }

  private func start(_ title: String, perform: @escaping @MainActor () async throws -> Void) {
    guard !unavailable else { return }
    issue = nil
    inProgress = title
    operation = Task { @MainActor in
      defer {
        inProgress = nil
        operation = nil
      }
      do { try await perform() }
      catch is CancellationError {}
      catch { issue = error.localizedDescription }
    }
  }
}
