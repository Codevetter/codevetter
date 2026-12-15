import AppKit
import Foundation
import Testing

@testable import CodeVetterFeature

@Suite
struct NativeRunFeedbackTests {
  @Test
  func baseFailureIsDistinctFromThePrimaryCommand() throws {
    let receipt = try decodeCheck()
    let feedback = try #require(LocalCheckFeedback(receipt: receipt))
    #expect(feedback.addedFailure)
    #expect(feedback.rows.map(\.status) == ["passed", "failed"])
    #expect(feedback.rows.last?.results == "8 tests failed")

    let incomplete = try #require(LocalCheckFeedback(receipt: decodeCheck(exit: "null")))
    #expect(!incomplete.addedFailure)
    #expect(incomplete.rows.first?.status == "no_confidence")

    #expect(try LocalCheckFeedback(receipt: decodeCheck(extra: "[]")) == nil)
  }

  @Test
  func pairedSamplesKeepTheEngineVerdictAndShippingDecision() throws {
    let result = try decodeComparison()
    let feedback = try #require(PairedPerformanceFeedback(result: result))
    let metric = try #require(feedback.metrics.first)
    #expect(feedback.verdict == "no_confidence")
    #expect(feedback.recommendation == false)
    #expect(metric.baseline == 47.496)
    #expect(metric.candidate == 50.026)
    #expect(metric.unit == "ms/op")
    #expect(metric.observedPercent == 5.327)

    #expect(try PairedPerformanceFeedback(result: decodeComparison(candidate: "null")) == nil)
    #expect(
      PairedPerformanceFeedback(
        result: .object([
          "schema_version": .string("runtime-performance-diagnosis/v1"),
          "verdict": .object(["status": .string("measured")]),
        ])) == nil)
  }

  @MainActor
  @Test
  func nativeFeedbackRendersAtSupportedWindowWidths() throws {
    guard let output = ProcessInfo.processInfo.environment["CODEVETTER_FEEDBACK_CAPTURE_DIR"]
    else { return }

    let testing = WorkbenchModel()
    testing.section = .testing
    let evidencePath = ProcessInfo.processInfo.environment["CODEVETTER_FEEDBACK_CHECK_FIXTURE"]
    if let evidencePath {
      let data = try Data(contentsOf: URL(fileURLWithPath: evidencePath))
      testing.receipt = try JSONDecoder().decode(VerificationReceipt.self, from: data)
    } else {
      testing.receipt = try decodeCheck()
    }
    testing.repositoryPath = try #require(testing.receipt?.repoPath)
    #expect(try #require(testing.receipt).independentCorrectness?.isEmpty == false)

    let performance = WorkbenchModel()
    performance.section = .performance
    performance.repositoryPath = "/fixture/starboard"
    performance.performanceState = .completed
    let plan = performanceFixtureReceipt(
      requestID: "perf-plan", operation: "plan",
      result:
        #"{"schema_version":"performance-execution-plan/v1","decision":{"status":"admitted","reason":"Benchmark admitted.","blockers":[]},"limitations":[]}"#
    )
    let comparisonJSON = String(
      decoding: try JSONEncoder().encode(decodeComparison()), as: UTF8.self)
    let paired = performanceFixtureReceipt(
      requestID: "perf-paired", operation: "verify_paired", result: comparisonJSON)
    performance.performancePlanReceipt = try JSONDecoder().decode(
      PerformanceRunReceipt.self, from: Data(plan.utf8))
    performance.performanceResultReceipt = try JSONDecoder().decode(
      PerformanceRunReceipt.self, from: Data(paired.utf8))

    for width in [980, 1_180, 1_440] {
      for (name, model) in [("testing", testing), ("performance", performance)] {
        let destination = URL(fileURLWithPath: output).appending(path: "\(name)-\(width).png")
        try captureWorkbench(
          model, at: destination, appearance: .darkAqua,
          width: CGFloat(width), height: width == 980 ? 640 : 800)
        #expect(FileManager.default.fileExists(atPath: destination.path))
      }
    }
  }

  private func decodeCheck(exit: String = "0", extra: String? = nil) throws
    -> VerificationReceipt
  {
    let independent =
      extra ?? """
        [{"base_blob":"base-blob","status":"failed","duration_ms":665,
          "target":{"adapter":"node-test","target":"test/provenance.test.mjs","source":"base_revision"},
          "evidence":{"capture":{"selection":{"complete":true,"matched":{"failed":8}}}},"limitations":[]}]
        """
    let skipped = #"{"status":"skipped","duration_ms":0,"evidence":{},"limitations":[]}"#
    let receipt = """
      {"schema_version":"codevetter.local-check/v1","repo_path":"/fixture/codevetter",
       "ran_at":"2026-11-30T08:30:00Z","task":"Verify coverage provenance",
       "source":{"kind":"range","input":"base..head","base_sha":"base","head_sha":"candidate","changed_paths":[]},
       "independent_correctness":\(independent),
       "stages":{"review":\(skipped),"performance":\(skipped),"optimization":\(skipped),
         "correctness":{"status":"failed","duration_ms":900,
           "target":{"adapter":"node-test","target":"test/campaign.test.mjs","source":"explicit"},
           "evidence":{"terminal":{"status":"exited","exit_code":\(exit)}},"limitations":[]}}}
      """
    return try JSONDecoder().decode(VerificationReceipt.self, from: Data(receipt.utf8))
  }

  private func decodeComparison(candidate: String = "50.026") throws -> PerformanceJSONValue {
    let result = """
      {"schema_version":"runtime-optimization-verification/v1",
       "evidence_mode":"paired_interleaved",
       "verdict":{"status":"no_confidence","reason":"Wall-time samples are too variable."},
       "decisions":{"shipping_recommended":false},
       "observed":[{"kind":"scale_point_comparison","points":[
         {"input":50000,"unit":"ms/op","baseline":47.496,"current":\(candidate),"delta_percent":5.327}
       ]}],"limitations":[]}
      """
    return try JSONDecoder().decode(PerformanceJSONValue.self, from: Data(result.utf8))
  }
}
