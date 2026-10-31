// XCTest performance tests of the app with a 20 000-note deck (the deck of
// StressUITests): launch to the deck rows, which includes the launch.
// (Scrolling is in PerformanceTests: the hitch metric gives nothing on a
// simulator.)
// Baselines are in Inza.xcodeproj/xcshareddata/xcbaselines.

import XCTest

final class PerformanceUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    /// The account with the large deck imported, and its deck row.
    @MainActor
    private func importedAccount() -> XCUIApplication {
        let app = launch(["-importPath", StressUITests.deck.path])
        let row = app.cells.matching(NSPredicate(format: "label BEGINSWITH 'Twenty thousand'")).firstMatch
        XCTAssertTrue(row.appears(within: 180))
        waitUntil(120, "the deck list shows the card count") { (row.value as? String)?.hasSuffix("20000 cards.") ?? false }
        return app
    }

    /// From launch to the deck's row on screen with its counts.
    @MainActor
    func testLaunchToDeckRows() {
        importedAccount().terminate()
        let app = XCUIApplication()
        app.launchArguments = ["-uiStyle", "light"]
        let row = app.cells.matching(NSPredicate(format: "label BEGINSWITH 'Twenty thousand'")).firstMatch
        let manual = XCTMeasureOptions()
        manual.iterationCount = 5
        manual.invocationOptions = [.manuallyStop]
        measure(metrics: [XCTClockMetric()], options: manual) {
            app.launch()
            waitUntil(60, "the row with its counts") { (row.value as? String)?.hasSuffix("20000 cards.") ?? false }
            stopMeasuring()
            app.terminate()
        }
    }
}
