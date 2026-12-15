import SwiftUI

struct LocalCheckFeedback {
  struct TestRow {
    let title: String
    let target: String?
    let status: String
    let results: String?
  }

  let rows: [TestRow]
  let addedFailure: Bool

  init?(receipt: VerificationReceipt) {
    guard let primary = receipt.stages?.correctness,
      let independent = receipt.independentCorrectness, !independent.isEmpty
    else { return nil }

    // The aggregate stage can fail because of a base test. Its terminal
    // evidence still belongs to the primary test command.
    let evidence = primary.evidence
    let primaryCompleted = evidence.value(at: "terminal", "status")?.stringValue == "exited"
    let primaryExit = evidence.value(at: "terminal", "exit_code")?.numberValue
    let primaryPassed = primaryCompleted && primaryExit == 0
    let primaryStatus =
      switch primary.status {
      case "skipped", "no_confidence": primary.status
      default:
        !primaryCompleted || primaryExit == nil
          ? "no_confidence" : (primaryPassed ? "passed" : "failed")
      }

    rows =
      [Self.row("Primary test command", stage: primary, status: primaryStatus)]
      + independent.map { Self.row("Unchanged base test", stage: $0, status: $0.status) }
    addedFailure =
      primary.status == "failed" && primaryPassed
      && independent.contains(where: { $0.status == "failed" })
  }

  private static func row(_ title: String, stage: VerificationStage, status: String) -> TestRow {
    let selection = stage.evidence.value(at: "capture", "selection")
    let count = selection?.value(at: "matched", "failed")?.numberValue.flatMap { Int(exactly: $0) }
    let results =
      selection?.value(at: "complete")?.boolValue == true && status == "failed"
      ? count.flatMap { $0 > 0 ? "\($0) tests failed" : nil } : nil
    return TestRow(title: title, target: stage.target?.target, status: status, results: results)
  }
}

struct LocalCheckFeedbackView: View {
  let feedback: LocalCheckFeedback

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      PremiumFieldLabel("REPOSITORY TEST RESULTS")
      if feedback.addedFailure {
        Label(
          "A base-revision test caught a failure the primary command missed",
          systemImage: "exclamationmark.circle.fill"
        )
        .font(.system(size: 12, weight: .semibold))
        .foregroundStyle(EvidenceStyle.failure)
        .fixedSize(horizontal: false, vertical: true)
      }
      ForEach(Array(feedback.rows.enumerated()), id: \.offset) { _, row in
        HStack(alignment: .top, spacing: 8) {
          VStack(alignment: .leading, spacing: 3) {
            Text(row.title).font(.system(size: 11, weight: .medium))
            if let target = row.target {
              Text(target)
                .font(.system(size: 10, design: .monospaced))
                .foregroundStyle(.secondary)
                .truncationMode(.middle)
                .lineLimit(1)
                .help(target)
            }
          }
          Spacer(minLength: 8)
          Label(row.results ?? statusLabel(row.status), systemImage: statusIcon(row.status))
            .font(.system(size: 10, weight: .medium))
            .foregroundStyle(statusColor(row.status))
            .fixedSize()
        }
      }
    }
    .padding(14)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(EvidenceStyle.surface, in: RoundedRectangle(cornerRadius: 9))
    .overlay { RoundedRectangle(cornerRadius: 9).stroke(EvidenceStyle.separator) }
    .accessibilityIdentifier("local-check-testing-feedback")
  }

  private func statusLabel(_ status: String) -> String {
    switch status {
    case "passed": "Passed"
    case "failed": "Failed"
    case "skipped": "Skipped"
    default: "Unverified"
    }
  }

  private func statusIcon(_ status: String) -> String {
    switch status {
    case "passed": "checkmark.circle"
    case "failed": "xmark.circle"
    default: "circle.dashed"
    }
  }

  private func statusColor(_ status: String) -> Color {
    switch status {
    case "passed": EvidenceStyle.success
    case "failed": EvidenceStyle.failure
    default: .secondary
    }
  }
}

struct PairedPerformanceFeedback {
  struct Metric {
    let title: String
    let unit: String
    let baseline: Double
    let candidate: Double
    let observedPercent: Double?

    init?(title: String, unit: String, comparison: PerformanceJSONValue?) {
      guard let comparison,
        let baseline = comparison.value(at: "baseline")?.numberValue,
        let candidate = comparison.value(at: "current")?.numberValue,
        baseline.isFinite, candidate.isFinite, baseline >= 0, candidate >= 0
      else { return nil }
      self.title = title
      self.unit = unit
      self.baseline = baseline
      self.candidate = candidate
      observedPercent = comparison.value(at: "delta_percent")?.numberValue.flatMap {
        $0.isFinite ? $0 : nil
      }
    }
  }

  let metrics: [Metric]
  let verdict: String
  let reason: String?
  let recommendation: Bool?

  init?(result: PerformanceJSONValue) {
    guard result.value(at: "schema_version")?.stringValue == "runtime-optimization-verification/v1",
      let status = result.value(at: "verdict", "status")?.stringValue
    else { return nil }
    verdict = status
    reason = result.value(at: "verdict", "reason")?.stringValue
    recommendation = result.value(at: "decisions", "shipping_recommended")?.boolValue
    metrics = (result.value(at: "observed")?.arrayValue ?? []).flatMap(Self.metrics)
    guard !metrics.isEmpty else { return nil }
  }

  private static func metrics(_ observation: PerformanceJSONValue) -> [Metric] {
    let metric: Metric?
    switch observation.value(at: "kind")?.stringValue {
    case "scale_point_comparison":
      guard let point = observation.value(at: "points")?.arrayValue?.last,
        let input = point.value(at: "input")?.numberValue,
        let unit = point.value(at: "unit")?.stringValue, !unit.isEmpty
      else { return [] }
      metric = Metric(
        title: "Largest measured input · \(input.formatted())", unit: unit,
        comparison: point)
    case "playwright_flow_comparison":
      metric = Metric(
        title: "Browser test duration", unit: "ms",
        comparison: observation.value(at: "duration_ms"))
    case "go_benchmark_comparison":
      return [
        ("Latency", "ns/op", "ns_per_op"), ("Allocated bytes", "B/op", "bytes_per_op"),
        ("Allocations", "allocs/op", "allocs_per_op"),
      ].compactMap { title, unit, key in
        Metric(title: title, unit: unit, comparison: observation.value(at: "metrics", key))
      }
    case "wall_time_comparison":
      guard let comparison = observation.value(at: "comparison"),
        let baseline = comparison.value(at: "baseline", "median"),
        let candidate = comparison.value(at: "current", "median")
      else { return [] }
      metric = Metric(
        title: "Median wall time", unit: "ms",
        comparison: .object([
          "baseline": baseline, "current": candidate,
          "delta_percent": comparison.value(at: "delta_percent") ?? .null,
        ]))
    default:
      return []
    }
    return metric.map { [$0] } ?? []
  }
}

struct PairedPerformanceFeedbackView: View {
  let feedback: PairedPerformanceFeedback

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack(alignment: .top) {
        PremiumFieldLabel("BASELINE VS CANDIDATE")
        Spacer(minLength: 8)
        StatusPill(
          label: feedback.verdict.replacingOccurrences(of: "_", with: " ").capitalized,
          color: verdictColor
        )
      }
      ForEach(Array(feedback.metrics.enumerated()), id: \.offset) { index, metric in
        if index > 0 { Divider() }
        VStack(alignment: .leading, spacing: 6) {
          HStack {
            Text(metric.title).font(.system(size: 12, weight: .semibold))
            Spacer(minLength: 4)
            if let delta = metric.observedPercent {
              let format = FloatingPointFormatStyle<Double>.number
                .precision(.fractionLength(0...1)).sign(strategy: .always())
              Text("Observed change \(delta.formatted(format))%")
                .font(.system(size: 10, design: .monospaced))
                .foregroundStyle(.secondary)
            }
          }
          bar("Baseline", value: metric.baseline, metric: metric, color: .secondary)
          bar(
            "Candidate", value: metric.candidate, metric: metric,
            color: EvidenceStyle.amberForeground)
        }
        .accessibilityElement(children: .combine)
      }
      if let reason = feedback.reason {
        Text(reason)
          .font(.system(size: 11))
          .foregroundStyle(.secondary)
          .fixedSize(horizontal: false, vertical: true)
      }
      if let recommended = feedback.recommendation {
        Text(recommended ? "Shipping recommended" : "Shipping recommendation withheld")
          .font(.system(size: 10, weight: .medium))
          .foregroundStyle(recommended ? EvidenceStyle.success : Color.secondary)
      }
    }
    .padding(14)
    .background(EvidenceStyle.surface, in: RoundedRectangle(cornerRadius: 9))
    .overlay { RoundedRectangle(cornerRadius: 9).stroke(EvidenceStyle.separator) }
    .accessibilityIdentifier("paired-performance-feedback")
  }

  private func bar(
    _ label: String, value: Double, metric: PairedPerformanceFeedback.Metric, color: Color
  ) -> some View {
    let maximum = max(metric.baseline, metric.candidate)
    return HStack(spacing: 10) {
      Text(label)
        .font(.system(size: 11))
        .frame(width: 61, alignment: .leading)
      GeometryReader { geometry in
        ZStack(alignment: .leading) {
          Capsule().fill(EvidenceStyle.separator)
          Capsule().fill(color)
            .frame(width: geometry.size.width * (maximum > 0 ? value / maximum : 0))
        }
      }
      .frame(height: 6)
      .accessibilityHidden(true)
      Text("\(value.formatted(.number.precision(.fractionLength(0...3)))) \(metric.unit)")
        .font(.system(size: 11, weight: .medium, design: .monospaced))
        .monospacedDigit()
        .fixedSize()
    }
    .accessibilityElement(children: .combine)
  }

  private var verdictColor: Color {
    switch feedback.verdict {
    case "confirmed": EvidenceStyle.success
    case "rejected": EvidenceStyle.failure
    default: EvidenceStyle.warning
    }
  }
}
