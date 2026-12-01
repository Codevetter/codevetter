import XCTest

final class CodeVetterUITests: XCTestCase {
  private var testingRepository: URL!

  override func setUpWithError() throws {
    // Put setup code here. This method is called before the invocation of each test method in the class.

    // In UI tests it is usually best to stop immediately when a failure occurs.
    continueAfterFailure = false
    testingRepository = FileManager.default.temporaryDirectory
      .appending(path: "codevetter-ui-repository-\(UUID().uuidString)")
    try FileManager.default.createDirectory(
      at: testingRepository.appending(path: ".git"),
      withIntermediateDirectories: true
    )
    // In UI tests it’s important to set the initial state - such as interface orientation - required for your tests before they run. The setUp method is a good place to do this.
  }

  override func tearDownWithError() throws {
    if let testingRepository {
      try? FileManager.default.removeItem(at: testingRepository)
    }
    // Put teardown code here. This method is called after the invocation of each test method in the class.
  }

  @MainActor
  func testPrimaryWorkbenchIsVisible() throws {
    let app = XCUIApplication()
    app.launch()
    app.activate()
    dismissNativeFirstRunIfPresented(testCase: self, app: app)
    XCTAssertTrue(app.textFields.ci("navigator-github-url").waitForExistence(timeout: 5))
    for destination in [
      "Explore", "Review", "Testing", "Performance", "Runs", "Settings",
    ] {
      XCTAssertTrue(app.buttons.ci(destination).exists, "Missing retained surface: \(destination)")
    }

    XCTAssertFalse(app.buttons.ci("Usage").exists)

    app.buttons.ci("Runs").click()
    assertSelected(app.buttons.ci("Runs"))
    XCTAssertTrue(app.staticTexts.ci("INVOCATION LEDGER").waitForExistence(timeout: 5))
    XCTAssertTrue(app.buttons.ci("Choose ledger…").exists)
    let verificationResults = app.radioButtons.ci("Verification results")
    XCTAssertTrue(verificationResults.exists)
    verificationResults.click()
    XCTAssertTrue(app.staticTexts.ci("EVIDENCE LEDGER").waitForExistence(timeout: 5))
  }

  @MainActor
  func testCommandPaletteSearchesAndOpensAWorkspaceFromTheKeyboard() throws {
    let app = XCUIApplication()
    app.launch()
    app.activate()
    dismissNativeFirstRunIfPresented(testCase: self, app: app)
    XCTAssertTrue(app.textFields.ci("navigator-github-url").waitForExistence(timeout: 5))

    let palette = app.descendants(matching: .any)["command-palette"]
    openCommandPaletteWithKeyboard(app, palette: palette)
    let search = app.textFields.ci("command-palette-search")
    XCTAssertTrue(search.waitForExistence(timeout: 2))
    search.typeText("Performance")
    search.typeKey(.return, modifierFlags: [])

    XCTAssertTrue(palette.waitForNonExistence(timeout: 3))
    assertSelected(app.buttons.ci("workbench-section-performance"))
    XCTAssertTrue(
      app.descendants(matching: .any)["performance-workspace"].waitForExistence(timeout: 2))

    openCommandPaletteWithKeyboard(app, palette: palette)
    let reopenedSearch = app.textFields.ci("command-palette-search")
    XCTAssertTrue(reopenedSearch.waitForExistence(timeout: 2))
    reopenedSearch.typeKey(.downArrow, modifierFlags: [])
    reopenedSearch.typeKey(.return, modifierFlags: [])
    XCTAssertTrue(palette.waitForNonExistence(timeout: 3))
    assertSelected(app.buttons.ci("workbench-section-review"))

    openCommandPaletteWithKeyboard(app, palette: palette)
    app.typeKey(.escape, modifierFlags: [])
    XCTAssertTrue(palette.waitForNonExistence(timeout: 3))
    assertSelected(app.buttons.ci("workbench-section-review"))
  }

  @MainActor
  func testTestingWorkspaceExposesTheDirectPreviewContract() throws {
    let app = XCUIApplication()
    app.launch()
    app.activate()
    dismissNativeFirstRunIfPresented(testCase: self, app: app)

    app.buttons.ci("Testing").click()

    assertSelected(app.buttons.ci("Testing"))
    XCTAssertTrue(
      app.descendants(matching: .any)["testing-workspace"].waitForExistence(timeout: 2))
    XCTAssertTrue(app.buttons.ci("Choose testing repository").exists)
    XCTAssertTrue(app.radioButtons.ci("Git range").exists)
    XCTAssertTrue(app.radioButtons.ci("GitHub pull request").exists)
    let advancedSetup = app.descendants(matching: .any)["advanced-testing-setup"]
    XCTAssertTrue(advancedSetup.exists)
    advancedSetup.click()
    XCTAssertTrue(app.checkBoxes["Allow this bounded preview verification"].exists)
    XCTAssertTrue(app.buttons.ci("Run preview proof").exists)
    XCTAssertFalse(app.buttons.ci("Run preview proof").isEnabled)
    XCTAssertTrue(app.staticTexts.ci("WHAT HAPPENS NEXT").exists)
    XCTAssertTrue(app.buttons.ci("Use Review comparison").exists)
    XCTAssertFalse(app.buttons.ci("Use Review comparison").isEnabled)
  }

  @MainActor
  func testTestingLoadsCIWhenTheChangeIsEntered() throws {
    let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
      .appendingPathComponent("../../..").standardizedFileURL
    let cli = root.appending(path: "crates/codevetter-core/target/debug/codevetter")
    XCTAssertTrue(FileManager.default.isExecutableFile(atPath: cli.path))

    let gitPath = try String(
      contentsOf: root.appending(path: "artifacts/native-checks/ui-git-path.txt"), encoding: .utf8
    ).trimmingCharacters(in: .whitespacesAndNewlines)
    let git = URL(fileURLWithPath: gitPath)
    XCTAssertTrue(FileManager.default.isExecutableFile(atPath: git.path))
    _ = try fixtureGit(git, ["init", "-q", "-b", "main"])
    _ = try fixtureGit(git, ["commit", "--allow-empty", "-qm", "Fixture base"])
    _ = try fixtureGit(git, ["switch", "-qc", "candidate"])
    _ = try fixtureGit(git, ["commit", "--allow-empty", "-qm", "Fixture head"])
    _ = try fixtureGit(git, ["remote", "add", "origin", "https://github.com/example/automatic-ci.git"])
    let head = try fixtureGit(git, ["rev-parse", "HEAD"])

    let mock = root.appending(path: "artifacts/automatic-ci-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: mock, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: mock) }
    let gh = mock.appending(path: "gh")
    let runs: [String: Any] = ["workflow_runs": [[
      "id": 17, "name": "Automatically loaded CI", "path": ".github/workflows/ci.yml",
      "head_sha": head, "event": "push", "status": "in_progress",
      "run_attempt": 1, "created_at": "2026-12-01T00:00:00Z",
    ]]]
    try JSONSerialization.data(withJSONObject: runs)
      .write(to: mock.appending(path: "runs.json"), options: .atomic)
    let jobs = mock.appending(path: "jobs.json")
    try writeFixtureCIJob("Automatic test job", to: jobs)
    let script = """
      #!/bin/sh
      directory=${0%/*}
      case "$*" in
        */actions/runs/17/jobs?*) /usr/bin/touch "$directory/jobs-requested"
          exec /bin/cat "$directory/jobs.json" ;;
        */actions/runs?head_sha=*) exec /bin/cat "$directory/runs.json" ;;
        *) exit 1 ;;
      esac
      """
    try script.write(to: gh, atomically: true, encoding: .utf8)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: gh.path)
    let app = XCUIApplication()
    app.launchEnvironment["CODEVETTER_CLI_PATH"] = cli.path
    app.launchEnvironment["PATH"] =
      "\(mock.path):\(git.deletingLastPathComponent().path):/usr/bin:/bin:/usr/sbin:/sbin"
    app.launchArguments = [
      "--ui-test-repository", testingRepository.path, "--ui-test-section", "Testing",
    ]
    app.launch()
    defer { app.terminate() }
    dismissNativeFirstRunIfPresented(testCase: self, app: app)
    let field = app.textFields["testing-change-input"].firstMatch
    XCTAssertTrue(field.waitForExistence(timeout: 5))
    field.click()
    field.typeKey("a", modifierFlags: .command)
    field.typeText("main..HEAD")
    field.typeKey(.return, modifierFlags: [])
    XCTAssertEqual(field.value as? String, "main..HEAD")

    let requested = mock.appending(path: "jobs-requested")
    let autoInspection = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
      FileManager.default.fileExists(atPath: requested.path)
    }, object: nil)
    let firstInspection = XCTWaiter.wait(for: [autoInspection], timeout: 15)
    if firstInspection != .completed {
      retainNativeRuntimeEvidence(testCase: self, app: app, name: "automatic-ci-no-inspection")
    }
    XCTAssertEqual(firstInspection, .completed, "Entering a valid range must start CI inspection")

    let scroll = app.scrollViews["testing-setup-scroll"]
    XCTAssertTrue(scroll.exists)
    scroll.scroll(byDeltaX: 0, deltaY: -max(220, scroll.frame.height * 0.70))
    let initialJob = app.links.ci("Automatic test job")
    let visible = initialJob.waitForExistence(timeout: 12)
    retainNativeRuntimeEvidence(testCase: self, app: app, name: "automatic-ci-initial")
    XCTAssertTrue(visible, "The automatically loaded CI job must be visible after scrolling")
    try writeFixtureCIJob("Refreshed test job", to: jobs)
    let refreshed = app.links.ci("Refreshed test job").waitForExistence(timeout: 36)
    retainNativeRuntimeEvidence(testCase: self, app: app, name: "automatic-ci-refresh")
    XCTAssertTrue(refreshed, "The job must update without a refresh click")
  }

  private func fixtureGit(_ executable: URL, _ arguments: [String]) throws -> String {
    let process = Process()
    let output = Pipe()
    process.executableURL = executable
    process.currentDirectoryURL = testingRepository
    process.arguments = [
      "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
      "-c", "commit.gpgsign=false",
    ] + arguments
    process.standardOutput = output
    try process.run()
    let result = output.fileHandleForReading.readDataToEndOfFile()
    process.waitUntilExit()
    XCTAssertEqual(process.terminationStatus, 0, arguments.joined(separator: " "))
    return String(decoding: result, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
  }

  private func writeFixtureCIJob(_ name: String, to url: URL) throws {
    let job: [String: Any] = [
      "id": 22, "name": name, "status": "completed", "conclusion": "success",
    ]
    try JSONSerialization.data(withJSONObject: ["jobs": [job]]).write(to: url, options: .atomic)
  }

  @MainActor
  func testTestingWorkspaceExposesEveryMigratedForegroundWorkbench() throws {
    let app = XCUIApplication()
    app.launchArguments = [
      "--ui-test-repository", testingRepository.path,
      "--ui-test-section", "Testing",
    ]
    app.launch()
    app.activate()
    dismissNativeFirstRunIfPresented(testCase: self, app: app)

    assertSelected(app.buttons.ci("Testing"))
    for workspace in [
      ("Warm changed proof", "warm-verification-workspace"),
      ("Differential", "differential-verification-workspace"),
      ("Scenarios", "scenario-compiler-workspace"),
      ("PR watcher", "trex-watcher-workspace"),
    ] {
      app.menuButtons.ci("Testing tools").click()
      retainNativeRuntimeEvidence(testCase: self, app: app, name: "testing-tools-\(workspace.0)")
      let trigger = app.menuItems.ci(workspace.0)
      XCTAssertTrue(trigger.waitForExistence(timeout: 3), "Missing \(workspace.0) trigger")
      XCTAssertTrue(trigger.isEnabled, "\(workspace.0) should be reachable with a repository")
      trigger.click()
      let surface = app.descendants(matching: .any)[workspace.1]
      XCTAssertTrue(surface.waitForExistence(timeout: 5), "Missing \(workspace.1)")
      XCTAssertTrue(app.buttons.ci("Done").waitForExistence(timeout: 2))
      app.buttons.ci("Done").click()
      XCTAssertTrue(surface.waitForNonExistence(timeout: 3), "\(workspace.0) did not dismiss")
    }
  }

  @MainActor
  func testRetiredUsageLaunchRouteOpensExplore() throws {
    let app = XCUIApplication()
    app.launchArguments = ["--ui-test-section", "Usage"]
    app.launch()
    app.activate()
    dismissNativeFirstRunIfPresented(testCase: self, app: app)
    assertSelected(app.buttons.ci("Explore"))
    XCTAssertFalse(app.buttons.ci("Usage").exists)
  }

  @MainActor
  func testExploreStartsWithReadOnlyGitHubImport() throws {
    let app = XCUIApplication()
    app.launch()
    app.activate()
    dismissNativeFirstRunIfPresented(testCase: self, app: app)

    app.buttons.ci("Explore").click()
    assertSelected(app.buttons.ci("Explore"))
    XCTAssertTrue(
      app.textFields.ci("navigator-github-url").waitForExistence(timeout: 2))
    XCTAssertTrue(app.buttons.ci("Open local repository…").exists)
    XCTAssertTrue(app.buttons.ci("Verify a local change").isHittable)
    XCTAssertTrue(
      app.staticTexts.ci("Read-only by design. Repository code does not run when you open it.").exists)
    app.menuBars.menuBarItems.ci("File").click()
    app.menuItems.ci("Open Repository…").click()
    XCTAssertTrue(app.sheets.firstMatch.waitForExistence(timeout: 3))
    app.typeKey(.escape, modifierFlags: [])
  }

  @MainActor
  func testReviewWorkspaceExposesIndependentClaudeAndCodexStrategy() throws {
    let app = XCUIApplication()
    app.launchArguments = [
      "--ui-test-repository", testingRepository.path,
      "--ui-test-section", "Review",
    ]
    app.launch()
    app.activate()
    dismissNativeFirstRunIfPresented(testCase: self, app: app)

    assertSelected(app.buttons.ci("Review"))
    app.buttons.ci("Verify a local change").click()
    retainNativeRuntimeEvidence(testCase: self, app: app, name: "review-strategy-after-click")
    let strategy = app.descendants(matching: .any)["review-strategy"]
    XCTAssertTrue(strategy.waitForExistence(timeout: 3))
    XCTAssertTrue(app.radioButtons.ci("Claude").exists)
    XCTAssertTrue(app.radioButtons.ci("Codex").exists)
    let cross = app.radioButtons.ci("Claude + Codex")
    XCTAssertTrue(cross.exists)
    cross.click()
    XCTAssertTrue(
      app.staticTexts[
        "Runs independent Claude then Codex passes against the same immutable change. Agreement is coverage, not proof."
      ].waitForExistence(timeout: 4),
      "The selected strategy did not update the review contract"
    )
  }

  @MainActor
  func testSettingsWorkspaceExcludesSecretsAndPreservesEverySection() throws {
    let app = XCUIApplication()
    app.launch()
    app.activate()
    dismissNativeFirstRunIfPresented(testCase: self, app: app)

    app.buttons.ci("Settings").click()

    assertSelected(app.buttons.ci("Settings"))
    XCTAssertTrue(app.staticTexts.ci("PREFERENCES AND CONNECTIONS").waitForExistence(timeout: 2))
    XCTAssertTrue(app.staticTexts.ci("SETTINGS SECTIONS").exists)
    XCTAssertTrue(app.buttons.ci("Refresh general settings").exists)
    XCTAssertTrue(app.staticTexts.ci("Saved on this Mac").exists)
    for section in [
      "General", "Appearance", "Integrations", "Agents", "Agent MCP", "Notifications", "History",
      "Rubrics", "Ops", "Memories", "About",
    ] {
      XCTAssertTrue(app.buttons.ci(section).exists, "Missing settings section: \(section)")
    }

    selectSettingsSection("mcp", in: app)
    XCTAssertTrue(app.buttons.ci("Refresh mcp settings").exists)

    selectSettingsSection("usage", in: app)
    XCTAssertTrue(app.buttons.ci("Refresh usage settings").waitForExistence(timeout: 5))

    selectSettingsSection("rubrics", in: app)
    XCTAssertTrue(
      app.descendants(matching: .any)["rubric-settings-workspace"].waitForExistence(timeout: 5),
      "Rubrics workspace did not open"
    )

    // Exercise both ends of the rail after content changes, not just rows that
    // happen to be visible at launch. Selection must follow one real click.
    selectSettingsSection("about", in: app)
    XCTAssertTrue(app.buttons.ci("Refresh about settings").exists)
    selectSettingsSection("general", in: app)
    XCTAssertTrue(app.buttons.ci("Refresh general settings").exists)
  }

  @MainActor
  func testPerformanceWorkspaceExposesTheRustAdmissionContract() throws {
    let app = XCUIApplication()
    app.launch()
    app.activate()
    dismissNativeFirstRunIfPresented(testCase: self, app: app)

    app.buttons.ci("Performance").click()

    assertSelected(app.buttons.ci("Performance"))
    XCTAssertTrue(
      app.descendants(matching: .any)["performance-workspace"].waitForExistence(timeout: 2))
    XCTAssertTrue(app.buttons.ci("Choose performance repository").exists)
    XCTAssertTrue(app.popUpButtons.ci("Performance adapter").exists)
    XCTAssertTrue(app.buttons.ci("performance-scope-planner-resolve").exists)
    let advancedSource = app.descendants(matching: .any)["advanced-performance-source-options"]
    XCTAssertTrue(advancedSource.exists)
    advancedSource.click()
    XCTAssertTrue(app.buttons.ci("Plan").exists)
    XCTAssertFalse(app.buttons.ci("Plan").isEnabled)
    XCTAssertTrue(app.buttons.ci("Capture evidence").exists)
    XCTAssertFalse(app.buttons.ci("Capture evidence").isEnabled)
    XCTAssertTrue(app.staticTexts.ci("Choose a workload, then plan the measurement.").exists)
    XCTAssertTrue(app.staticTexts.ci("Planning does not execute project code").exists)
  }

  @MainActor
  func testLaunchPerformance() {
    measure(metrics: [XCTApplicationLaunchMetric(waitUntilResponsive: true)]) {
      XCUIApplication().launch()
    }
  }

  @MainActor
  private func selectSettingsSection(
    _ section: String,
    in app: XCUIApplication,
    file: StaticString = #filePath,
    line: UInt = #line
  ) {
    let rail = app.scrollViews["settings-section-rail"]
    let button = app.buttons.ci("settings-section-\(section)")
    guard rail.waitForExistence(timeout: 2), button.waitForExistence(timeout: 2) else {
      XCTFail("Missing settings rail or section: \(section)", file: file, line: line)
      return
    }

    // A row above this viewport can still have a screen coordinate inside the
    // window header. Hosted XCTest clicked that point without auto-scrolling.
    // Use real, bounded rail scrolling before a single click; never force state
    // or retry a click that did not select its target.
    for _ in 0..<8 {
      let viewport = rail.frame
      let target = button.frame
      guard !viewport.isEmpty, !target.isEmpty else { break }
      if viewport.contains(target) { break }
      let distance = max(50, viewport.height * 0.7)
      if target.minY < viewport.minY {
        rail.scroll(byDeltaX: 0, deltaY: distance)
      } else if target.maxY > viewport.maxY {
        rail.scroll(byDeltaX: 0, deltaY: -distance)
      } else {
        break
      }
    }
    guard !button.frame.isEmpty, rail.frame.contains(button.frame), button.isHittable else {
      XCTFail(
        "Settings section \(section) is not visible/hittable: button=\(button.frame), rail=\(rail.frame)",
        file: file, line: line)
      return
    }
    print("SETTINGS_RAIL_CLICK section=\(section) button=\(button.frame) rail=\(rail.frame)")
    button.click()
    assertSelected(button, file: file, line: line)
    XCTAssertTrue(
      button.isHittable, "Selected section is not hittable: \(section)", file: file, line: line)
    XCTAssertTrue(
      !button.frame.isEmpty && rail.frame.intersects(button.frame),
      "Selected section \(section) remains clipped: button=\(button.frame), rail=\(rail.frame)",
      file: file, line: line
    )
    print("SETTINGS_RAIL_SELECTED section=\(section) button=\(button.frame) rail=\(rail.frame)")
  }

  @MainActor
  private func assertSelected(
    _ element: XCUIElement,
    timeout: TimeInterval = 3,
    file: StaticString = #filePath,
    line: UInt = #line
  ) {
    retainNativeRuntimeEvidence(
      testCase: self, app: XCUIApplication(), name: "\(name)-selection-\(element.identifier)")
    XCTAssertTrue(
      waitUntilSelected(element, timeout: timeout),
      "Selection did not settle",
      file: file,
      line: line
    )
  }

  @MainActor
  private func waitUntilSelected(_ element: XCUIElement, timeout: TimeInterval) -> Bool {
    let expectation = XCTNSPredicateExpectation(
      predicate: NSPredicate { object, _ in
        (object as? XCUIElement)?.isSelected == true
      },
      object: element
    )
    return XCTWaiter().wait(for: [expectation], timeout: timeout) == .completed
  }

  @MainActor
  private func openCommandPaletteWithKeyboard(_ app: XCUIApplication, palette: XCUIElement) {
    app.menuBars.menuBarItems.ci("View").click()
    XCTAssertTrue(app.menuItems.ci("Command Palette…").waitForExistence(timeout: 2))
    app.typeKey("k", modifierFlags: .command)
    XCTAssertTrue(palette.waitForExistence(timeout: 3))
  }

}
