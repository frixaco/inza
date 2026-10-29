// XCTest performance tests of the app with a 20 000-note deck (the deck of
// StressUITests): launch, and launch to the deck rows. (Scrolling is in
// PerformanceTests: the hitch metric gives nothing on a simulator.)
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
}
