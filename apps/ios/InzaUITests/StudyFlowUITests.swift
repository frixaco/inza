// End to end on the Rust core: import the sample deck through the preview,
// study a card (reveal, grade, undo), and open the math fixture.
//
// With `TEST_RUNNER_INZA_SCREENSHOT_DIR=/path` the test also writes a
// screenshot of each step, in light and dark mode:
//   <dir>/<device>-<light|dark>-<step>.png

import XCTest

final class StudyFlowUITests: XCTestCase {
    private var screenshotDir: URL? {
        guard let path = ProcessInfo.processInfo.environment["INZA_SCREENSHOT_DIR"], !path.isEmpty else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
    }

    private var device: String {
        UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone"
    }

    override func setUp() {
        continueAfterFailure = false
    }

    private func shot(_ app: XCUIApplication, _ name: String, _ appearance: String) {
        guard let dir = screenshotDir else { return }
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent("\(device)-\(appearance)-\(name).png")
        try? app.screenshot().pngRepresentation.write(to: url)
    }

    @MainActor
    func testImportSampleDeckAndStudy() throws {
        for appearance in screenshotDir == nil ? ["light"] : ["light", "dark"] {
            let app = XCUIApplication()
            app.launchArguments = ["-resetAccount", "YES", "-uiStyle", appearance]
            app.launch()

            // Empty account: the empty state offers the sample deck.
            let sample = app.buttons["Add the sample deck"].firstMatch
            XCTAssertTrue(sample.waitForExistence(timeout: 15))
            shot(app, "1-empty", appearance)
            sample.tap()

            // The preview lists what the import adds.
            let importButton = app.buttons["Import deck"]
            XCTAssertTrue(importButton.waitForExistence(timeout: 30))
            XCTAssertTrue(app.staticTexts["Kaishi 1.5k"].exists)
            shot(app, "2-import-preview", appearance)
            importButton.tap()

            // After the import the deck opens for study.
            let reveal = app.buttons["Show answer"]
            XCTAssertTrue(reveal.waitForExistence(timeout: 30))
            shot(app, "3-study-front", appearance)
            reveal.tap()

            let good = app.buttons["Good"]
            XCTAssertTrue(good.waitForExistence(timeout: 10))
            XCTAssertTrue(app.buttons["Again"].exists && app.buttons["Hard"].exists && app.buttons["Easy"].exists)
            shot(app, "4-study-back", appearance)
            good.tap()

            // The next card; undo brings the first one back to its front.
            XCTAssertTrue(reveal.waitForExistence(timeout: 10))
            shot(app, "5-next-card", appearance)
            let undo = app.navigationBars.buttons["Undo"]
            XCTAssertTrue(undo.waitForExistence(timeout: 5))
            let deadline = Date().addingTimeInterval(5)
            while !undo.isEnabled && Date() < deadline { RunLoop.current.run(until: Date().addingTimeInterval(0.2)) }
            XCTAssertTrue(undo.isEnabled)
            undo.tap()
            XCTAssertTrue(reveal.waitForExistence(timeout: 10))
            shot(app, "6-after-undo", appearance)

            // Grade the rest of the session with Again and Easy too.
            reveal.tap()
            XCTAssertTrue(app.buttons["Again"].waitForExistence(timeout: 10))
            shot(app, "6b-back-with-media", appearance)
            app.buttons["Again"].tap()
            XCTAssertTrue(reveal.waitForExistence(timeout: 10))
            reveal.tap()
            XCTAssertTrue(app.buttons["Easy"].waitForExistence(timeout: 10))
            app.buttons["Easy"].tap()

            // Back to the deck list: the deck shows its counts.
            if app.navigationBars.buttons["Decks"].exists { app.navigationBars.buttons["Decks"].tap() }
            XCTAssertTrue(app.staticTexts["Kaishi 1.5k"].waitForExistence(timeout: 10))
            shot(app, "7-deck-list", appearance)

            // Browse, then settings.
            app.navigationBars["Decks"].buttons["More"].tap()
            app.buttons["Browse cards"].tap()
            XCTAssertTrue(app.staticTexts["Symbol for oxygen?"].waitForExistence(timeout: 10))
            shot(app, "9-browse", appearance)
            app.navigationBars.buttons.element(boundBy: 0).tap()
            app.navigationBars["Decks"].buttons["Settings"].tap()
            XCTAssertTrue(app.buttons["Sign in"].waitForExistence(timeout: 10))
            XCTAssertTrue(app.staticTexts["Time zone"].waitForExistence(timeout: 10))
            shot(app, "10-settings", appearance)

            app.terminate()
        }
    }

    /// The note editor from the study screen, then stats and deck options
    /// from the deck list.
    @MainActor
    func testEditorStatsAndOptions() throws {
        for appearance in screenshotDir == nil ? ["light"] : ["light", "dark"] {
            let app = XCUIApplication()
            app.launchArguments = ["-resetAccount", "YES", "-uiStyle", appearance]
            app.launch()
            let sample = app.buttons["Add the sample deck"].firstMatch
            XCTAssertTrue(sample.waitForExistence(timeout: 15))
            sample.tap()
            XCTAssertTrue(app.buttons["Import deck"].waitForExistence(timeout: 30))
            app.buttons["Import deck"].tap()
            XCTAssertTrue(app.buttons["Show answer"].waitForExistence(timeout: 30))

            // Card actions → Edit note: the prompt is in an editable field.
            app.navigationBars.buttons["Card actions"].tap()
            app.buttons["Edit note"].tap()
            XCTAssertTrue(app.navigationBars["Edit note"].waitForExistence(timeout: 10))
            XCTAssertTrue(app.textViews["Prompt"].waitForExistence(timeout: 10))
            shot(app, "11-edit-note", appearance)
            app.navigationBars["Edit note"].buttons["Cancel"].tap()

            if app.navigationBars.buttons["Decks"].exists { app.navigationBars.buttons["Decks"].tap() }
            let deck = app.staticTexts["Kaishi 1.5k"].firstMatch
            XCTAssertTrue(deck.waitForExistence(timeout: 10))
            let decks = app.navigationBars["Decks"]
            decks.buttons["More"].tap()
            app.buttons["Stats"].tap()
            XCTAssertTrue(app.staticTexts["Retention · reviews of the last 30 days"].waitForExistence(timeout: 10))
            shot(app, "12-stats", appearance)
            app.navigationBars.buttons.element(boundBy: 0).tap()

            app.cells.firstMatch.press(forDuration: 1)
            app.buttons["Options"].tap()
            XCTAssertTrue(app.staticTexts["New cards per day"].waitForExistence(timeout: 10))
            shot(app, "13-options", appearance)

            // Browse: suspend a card with a swipe; it moves to Suspended.
            if !app.navigationBars["Decks"].exists { app.navigationBars.buttons.element(boundBy: 0).tap() }
            app.navigationBars["Decks"].buttons["More"].tap()
            app.buttons["Browse cards"].tap()
            let table = app.staticTexts["table"]
            XCTAssertTrue(table.waitForExistence(timeout: 10))
            table.swipeLeft()
            app.buttons["Suspend"].tap()
            app.buttons["Suspended"].tap()
            XCTAssertTrue(table.waitForExistence(timeout: 10))
            XCTAssertFalse(app.staticTexts["Symbol for oxygen?"].exists)
            shot(app, "14-browse-suspended", appearance)
            app.terminate()
        }
    }

    /// Two installs of one account through a dev server
    /// (`TEST_RUNNER_INZA_SYNC_SERVER`): A imports the sample deck and
    /// uploads its media; B (a fresh database) syncs and shows the card with
    /// the sentence audio and the image.
    @MainActor
    func testMediaReachesSecondDevice() throws {
        guard let server = ProcessInfo.processInfo.environment["INZA_SYNC_SERVER"], !server.isEmpty else {
            throw XCTSkip("set INZA_SYNC_SERVER to run against a server")
        }
        let account = ["-devSignIn", "ios-ui-\(UUID().uuidString)", "-server", server]

        // Device A.
        let a = XCUIApplication()
        a.launchArguments = ["-resetAccount", "YES"] + account
        a.launch()
        XCTAssertTrue(a.buttons["Add the sample deck"].firstMatch.waitForExistence(timeout: 15))
        a.buttons["Add the sample deck"].firstMatch.tap()
        XCTAssertTrue(a.buttons["Import deck"].waitForExistence(timeout: 30))
        a.buttons["Import deck"].tap()
        XCTAssertTrue(a.buttons["Show answer"].waitForExistence(timeout: 30))
        // The import syncs; settings show the upload.
        if a.navigationBars.buttons["Decks"].exists { a.navigationBars.buttons["Decks"].tap() }
        a.navigationBars["Decks"].buttons["Settings"].tap()
        let uploaded = a.staticTexts.matching(NSPredicate(format: "label CONTAINS '2 uploaded'")).firstMatch
        XCTAssertTrue(uploaded.waitForExistence(timeout: 30))
        shot(a, "media-a-settings", "light")
        a.terminate()

        // Device B: a new database, same account.
        let b = XCUIApplication()
        b.launchArguments = ["-resetAccount", "YES"] + account
        b.launch()
        let deck = b.staticTexts["Kaishi 1.5k"]
        XCTAssertTrue(deck.waitForExistence(timeout: 30))
        b.navigationBars["Decks"].buttons["Settings"].tap()
        let downloaded = b.staticTexts.matching(NSPredicate(format: "label CONTAINS 'downloaded' OR label CONTAINS 'Media up to date'")).firstMatch
        XCTAssertTrue(downloaded.waitForExistence(timeout: 30))
        shot(b, "media-b-settings", "light")
        b.navigationBars.buttons.element(boundBy: 0).tap()
        deck.tap()
        let reveal = b.buttons["Show answer"]
        XCTAssertTrue(reveal.waitForExistence(timeout: 15))
        reveal.tap()
        XCTAssertTrue(b.buttons["Good"].waitForExistence(timeout: 10))
        b.buttons["Good"].tap()
        XCTAssertTrue(reveal.waitForExistence(timeout: 10))
        reveal.tap()
        XCTAssertTrue(b.buttons["Play Sentence audio"].waitForExistence(timeout: 10))
        let image = b.images["A man introducing himself to three people"]
        XCTAssertTrue(image.waitForExistence(timeout: 10))
        // Let the image decode, then scroll it into view.
        RunLoop.current.run(until: Date().addingTimeInterval(1.5))
        shot(b, "media-b-card-top", "light")
        b.swipeUp()
        RunLoop.current.run(until: Date().addingTimeInterval(1))
        shot(b, "media-b-card", "light")
        b.terminate()
    }

    @MainActor
    func testMathFixtureRenders() throws {
        for appearance in screenshotDir == nil ? ["light"] : ["light", "dark"] {
            let app = XCUIApplication()
            app.launchArguments = ["-fixture", "15-math", "-uiStyle", appearance]
            app.launch()
            XCTAssertTrue(app.navigationBars["15-math"].waitForExistence(timeout: 15))
            // Math draws through the core's layout, not the placeholder.
            XCTAssertFalse(app.otherElements["Math"].exists)
            XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'π'")).firstMatch.exists)
            shot(app, "8-math-fixture", appearance)
            app.terminate()
        }
    }

    /// The conflicts screen with one open field conflict: pick the other
    /// device's version, then resolve. Needs a server with the dev issuer
    /// and an account that has one open conflict on the sample deck's
    /// oxygen note (two CLI devices that edit its prompt):
    /// `TEST_RUNNER_INZA_SYNC_SERVER` and `TEST_RUNNER_INZA_CONFLICT_ACCOUNT`.
    /// Skipped otherwise. It resolves the conflict, so each run needs a new
    /// account.
    @MainActor
    func testResolveConflict() throws {
        let env = ProcessInfo.processInfo.environment
        guard let server = env["INZA_SYNC_SERVER"], let account = env["INZA_CONFLICT_ACCOUNT"] else {
            throw XCTSkip("set INZA_SYNC_SERVER and INZA_CONFLICT_ACCOUNT")
        }
        let app = XCUIApplication()
        let appearance = env["INZA_APPEARANCE"] ?? "light"
        app.launchArguments = ["-resetAccount", "YES", "-devSignIn", account, "-server", server, "-uiStyle", appearance]
        app.launch()

        let issues = app.buttons["1 sync issue to resolve"]
        XCTAssertTrue(issues.waitForExistence(timeout: 30))
        shot(app, "20-deck-list-issue", appearance)
        issues.tap()

        let resolve = app.buttons["Keep chosen versions"]
        XCTAssertTrue(resolve.waitForExistence(timeout: 10))
        XCTAssertFalse(resolve.isEnabled, "every field needs a choice")
        let other = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Other device'")).firstMatch
        XCTAssertTrue(other.exists)
        other.tap()
        XCTAssertTrue(resolve.isEnabled)
        shot(app, "21-conflict-chosen", appearance)
        resolve.tap()

        XCTAssertTrue(app.staticTexts["No conflicts"].waitForExistence(timeout: 10))
        shot(app, "22-conflicts-resolved", appearance)
    }
}
