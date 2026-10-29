// End to end on the Rust core: import the sample deck through the preview,
// study a card (reveal, grade, undo), and open the math fixture.
//
// Screenshots: see UITestSupport.swift.

import XCTest

final class StudyFlowUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    @MainActor
    func testImportSampleDeckAndStudy() throws {
        for appearance in appearances {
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
        for appearance in appearances {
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

    @MainActor
    func testMathFixtureRenders() throws {
        for appearance in appearances {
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
}
