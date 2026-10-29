// XCTest performance tests of the app with a 20 000-note deck (the deck of
// StressUITests): launch, launch to the deck rows, and scrolling Browse.
// Baselines are in Inza.xcodeproj/xcshareddata/xcbaselines.

import XCTest

final class PerformanceUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func options(_ iterations: Int) -> XCTMeasureOptions {
        let o = XCTMeasureOptions()
        o.iterationCount = iterations
        return o
    }

    /// The account with the large deck imported, and its deck row.
    @MainActor
    private func importedAccount() -> XCUIApplication {
        let app = launch(["-importPath", StressUITests.deck.path])
        let row = app.cells.matching(NSPredicate(format: "label BEGINSWITH 'Twenty thousand'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 180))
        waitUntil(120, "the deck list shows the card count") { (row.value as? String)?.hasSuffix("20000 cards.") ?? false }
        return app
    }

    @MainActor
    func testLaunch() {
        importedAccount().terminate()
        let app = XCUIApplication()
        app.launchArguments = ["-uiStyle", "light"]
        measure(metrics: [XCTApplicationLaunchMetric(waitUntilResponsive: true)], options: options(5)) {
            app.launch()
        }
        app.terminate()
    }

    /// From launch to the deck's row on screen with its counts.
    @MainActor
    func testLaunchToDeckRows() {
        importedAccount().terminate()
        let app = XCUIApplication()
        app.launchArguments = ["-uiStyle", "light"]
        let row = app.cells.matching(NSPredicate(format: "label BEGINSWITH 'Twenty thousand'")).firstMatch
        let manual = options(5)
        manual.invocationOptions = [.manuallyStop]
        measure(metrics: [XCTClockMetric()], options: manual) {
            app.launch()
            XCTAssertTrue(row.waitForExistence(timeout: 60))
            stopMeasuring()
            app.terminate()
        }
    }

    /// Fast swipes through the 500 rows Browse shows: the scroll hitch
    /// ratio and the frame rate.
    @MainActor
    func testScrollBrowse() {
        let app = importedAccount()
        app.decksMenu("Browse cards")
        let table = app.tables.firstMatch
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH '単語'")).firstMatch.waitForExistence(timeout: 30))
        measure(metrics: [XCTOSSignpostMetric.scrollDecelerationMetric], options: options(5)) {
            table.swipeUp(velocity: .fast)
        }
        app.terminate()
    }
}
