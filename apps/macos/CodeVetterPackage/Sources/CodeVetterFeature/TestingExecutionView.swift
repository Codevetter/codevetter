import SwiftUI

struct TestingExecutionContext: Hashable {
  let repositoryPath: String
  let changeKind: TrexChangeKind
  let change: String

  var available: Bool { !repositoryPath.isEmpty && !change.isEmpty }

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
  case dispatch(head: String, branch: String)
  case retry(head: String, runID: UInt64)

  var expectedHead: String? {
    switch self {
    case .inspect: nil
    case .dispatch(let head, _), .retry(let head, _): head
    }
  }

  var arguments: [String] {
    switch self {
    case .inspect(let id):
      ["inspect"] + (id.map { ["--run-id", String($0)] } ?? [])
    case .dispatch(let head, let branch):
      ["dispatch", "--expect-head", head, "--branch", branch]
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
  let runs: [GitHubCIRun]
  let jobs: [GitHubCIJob]
  let jobsRunID: UInt64?
  let canRetry: Bool
  let actionRunID: UInt64?
  let actionIssue: String?

  var selectedRun: GitHubCIRun? { runs.first { $0.id == jobsRunID } }

  enum CodingKeys: String, CodingKey {
    case repository, source, runs, jobs
    case schemaVersion = "schema_version"
    case repoPath = "repo_path"
    case testWorkflow = "test_workflow"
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
  let event: String
  let status: String
  let conclusion: String?
  let runAttempt: Int
  let createdAt: String
  let runStartedAt: String?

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
  @State private var runner = CodeVetterProcessRunner()
  @State private var plan: VerificationReceipt?
  @State private var tests: VerificationReceipt?
  @State private var ci: GitHubCIReceipt?
  @State private var branch = ""
  @State private var issue: String?
  @State private var inProgress: String?
  @State private var operation: Task<Void, Never>?

  init(
    context: TestingExecutionContext, plan: VerificationReceipt? = nil,
    tests: VerificationReceipt? = nil, ci: GitHubCIReceipt? = nil
  ) {
    self.context = context
    _plan = State(initialValue: plan)
    _tests = State(initialValue: tests)
    _ci = State(initialValue: ci)
    _branch = State(initialValue: ci?.selectedRun?.headBranch ?? "")
  }

  private var unavailable: Bool { !context.available || operation != nil }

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
    .onDisappear {
      operation?.cancel()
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
        HStack(spacing: 8) {
          Button(ci == nil ? "Load CI" : "Refresh CI") {
            fetchCI(.inspect(runID: ci?.actionRunID))
          }.disabled(unavailable)
          if let ci, ci.runs.count > 1 {
            Menu("Other runs") {
              ForEach(ci.runs.filter { $0.id != ci.jobsRunID }, id: \.id) { run in
                Button("\(run.name) · \(run.conclusion ?? run.status)") {
                  fetchCI(.inspect(runID: run.id))
                }
              }
            }
            .disabled(unavailable)
          }
          if let ci, let run = ci.selectedRun, ci.canRetry {
            Button("Retry failed jobs") { fetchCI(.retry(head: ci.source.headSha, runID: run.id)) }
              .disabled(unavailable)
          }
        }
        .premiumSecondaryButton()
      }
      if let ci {
        Text("\(ci.repository) · \(ci.source.headSha.prefix(12))")
          .font(.system(size: 10, design: .monospaced)).foregroundStyle(.secondary)
        if let plan, plan.source.headSha != ci.source.headSha {
          Text("CI and local tests show different commits. Plan tests again to compare them.")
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
        if let workflow = ci.testWorkflow {
          HStack {
            Text(workflow).font(.system(size: 10, design: .monospaced))
            TextField("GitHub branch", text: $branch).textFieldStyle(.roundedBorder)
            Button("Run CI") { fetchCI(.dispatch(head: ci.source.headSha, branch: branch)) }
              .premiumSecondaryButton()
              .disabled(unavailable || branch.trimmingCharacters(in: .whitespaces).isEmpty)
          }
        } else {
          Text("Set .github/codevetter-ci.json on the default branch to enable CI controls.")
            .font(.system(size: 11)).foregroundStyle(.secondary)
        }
      } else {
        Text("Load GitHub runs for this exact commit.")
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
      Text("Attempt \(run.runAttempt)" + (run.queueDelay.map { " · Started after \($0)" } ?? ""))
        .font(.system(size: 10)).foregroundStyle(.secondary)
      ForEach(receipt.jobs.prefix(8)) { job in
        HStack {
          VStack(alignment: .leading, spacing: 2) {
            Text(job.name).lineLimit(1).truncationMode(.middle)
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
    start("Planning tests") {
      plan = try await runner.run(context.request(), preflight: true, onProgress: { _ in }).receipt
    }
  }

  private func runTests() {
    guard let plan, plan.status == "ready" else { return }
    tests = nil
    start("Running tests") {
      tests = try await runner.run(
        context.request(source: plan.source), preflight: false, onProgress: { _ in }).receipt
    }
  }

  private func fetchCI(_ action: GitHubCIAction) {
    start("Checking GitHub CI") {
      let receipt = try await runner.runGitHubCI(
        repositoryPath: context.repositoryPath, change: context.change, action: action)
      ci = receipt
      if branch.isEmpty { branch = receipt.selectedRun?.headBranch ?? "" }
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
