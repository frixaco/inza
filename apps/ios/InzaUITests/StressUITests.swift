// A 20 000-note deck on screen: the deck list, Browse (scroll and search)
// and study, at the default text size and at the largest accessibility
// size, in portrait and landscape, on iPhone and iPad. Times go to the log
// as `INZA-NUMBER`; with TEST_RUNNER_INZA_SCREENSHOT_DIR each step is a
// screenshot, in light and dark.

import XCTest

final class StressUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    override func tearDown() {
        XCUIDevice.shared.orientation = .portrait
    }

    static let deck: URL = {
        let root = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("stress-ui-deck", isDirectory: true)
        let dir = root.appendingPathComponent("notes", isDirectory: true)
        if FileManager.default.fileExists(atPath: root.appendingPathComponent("deck.yaml").path) { return root }
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        try? "format: open-deck\nid: stress/ui\ntitle: Twenty thousand words with a long title that wraps\n"
            .write(to: root.appendingPathComponent("deck.yaml"), atomically: true, encoding: .utf8)
        for start in stride(from: 0, to: 20_000, by: 1000) {
            var yaml = "notes:\n"
            for i in start..<start + 1000 {
                yaml += "  - {id: w\(i), type: prompt_response, tags: [stress/t\(i % 20)], prompt: \"単語 \(i) — word number \(i)\", answer: \"Answer \(i)\"}\n"
            }
            try? yaml.write(to: dir.appendingPathComponent(String(format: "%05d.yaml", start / 1000)), atomically: true, encoding: .utf8)
        }
        return root
    }()

    @MainActor
    private func measure(_ name: String, _ body: () -> Void) {
        let start = Date()
        body()
        print("INZA-NUMBER \(isPad ? "ipad" : "iphone") \(name): \(String(format: "%.0f", Date().timeIntervalSince(start) * 1000)) ms")
    }

    @MainActor
    private func run(size: String?, appearance: String) {
        let sizeArgs = size.map { ["-UIPreferredContentSizeCategoryName", $0] } ?? []
        let tag = size == nil ? "default" : "ax5"
        var app = launch(sizeArgs + ["-importPath", Self.deck.path], appearance: appearance)
        let row = app.cells.matching(NSPredicate(format: "label BEGINSWITH 'Twenty thousand'")).firstMatch
        measure("\(tag): launch to the imported deck on screen") { XCTAssertTrue(row.waitForExistence(timeout: 180)) }
        waitUntil(60, "the deck list shows the card count") { (row.value as? String)?.hasSuffix("20000 cards.") ?? false }
        shot(app, "60-stress-\(tag)-decks", appearance)

        app.decksMenu("Browse cards")
        let first = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH '単語'")).firstMatch
        measure("\(tag): Browse opens") { XCTAssertTrue(first.waitForExistence(timeout: 30)) }
        measure("\(tag): 8 fast swipes in Browse") {
            for _ in 0..<8 { app.swipeUp(velocity: .fast) }
        }
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH '単語'")).firstMatch.exists)
        shot(app, "61-stress-\(tag)-browse-scrolled", appearance)
        let search = app.searchFields.firstMatch
        if !search.isHittable { app.swipeDown(velocity: .fast); app.swipeDown(velocity: .fast) }
        search.tap()
        // One match: the list holds only the cells near the screen.
        measure("\(tag): search '11999' shows its card") {
            search.typeText("11999")
            XCTAssertTrue(app.staticTexts["単語 11999 — word number 11999"].waitForExistence(timeout: 20))
        }
        shot(app, "62-stress-\(tag)-search", appearance)
        // The search stays active and hides the navigation bar; study
        // starts from a new launch of the same account.
        app.terminate()
        app = launch(reset: false, sizeArgs, appearance: appearance)
        XCTAssertTrue(row.waitForExistence(timeout: 30))
        row.tap()
        let show = app.buttons["Show answer"]
        measure("\(tag): study opens") { XCTAssertTrue(show.waitForExistence(timeout: 30)) }
        shot(app, "63-stress-\(tag)-study-front", appearance)
        show.tap()
        let good = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Good'")).firstMatch
        XCTAssertTrue(good.waitForExistence(timeout: 10))
        shot(app, "64-stress-\(tag)-study-back", appearance)
        measure("\(tag): grade Good to the next card front") {
            good.tap()
            XCTAssertTrue(show.waitForExistence(timeout: 10))
        }

        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(show.waitForExistence(timeout: 10))
        RunLoop.current.run(until: Date().addingTimeInterval(1))
        XCTAssertTrue(show.isHittable, "Show answer is reachable in landscape")
        shot(app, "65-stress-\(tag)-study-landscape", appearance)
        show.tap()
        XCTAssertTrue(good.waitForExistence(timeout: 10))
        XCTAssertTrue(good.isHittable, "the grade buttons are reachable in landscape")
        shot(app, "66-stress-\(tag)-study-back-landscape", appearance)
        app.showDecks()
        shot(app, "67-stress-\(tag)-decks-landscape", appearance)
        XCUIDevice.shared.orientation = .portrait
        app.terminate()
    }

    /// A card of 1500 paragraphs (about 125 000 pt tall) shows its text,
    /// at the top and after scrolling, in study.
    @MainActor
    func testVeryLongCardInStudy() throws {
        let root = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("long-card-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root.appendingPathComponent("notes"), withIntermediateDirectories: true)
        try "format: open-deck\nid: stress/long\ntitle: Long card\n".write(to: root.appendingPathComponent("deck.yaml"), atomically: true, encoding: .utf8)
        let html = (0..<1500).map { "<p>Paragraph \($0): the quick brown fox jumps over the lazy dog.</p>" }.joined()
        try "notes:\n  - id: long\n    type: prompt_response\n    prompt: |\n      \(html)\n    answer: The end\n"
            .write(to: root.appendingPathComponent("notes/a.yaml"), atomically: true, encoding: .utf8)
        for a in appearances {
            let app = launch(["-importPath", root.path], appearance: a)
            let row = app.deckRow("Long card")
            XCTAssertTrue(row.waitForExistence(timeout: 60))
            row.tap()
            let start = Date()
            XCTAssertTrue(app.cardText(containing: "Paragraph 0:").waitForExistence(timeout: 60))
            print("INZA-NUMBER \(isPad ? "ipad" : "iphone") 1500-paragraph card on screen: \(String(format: "%.0f", Date().timeIntervalSince(start) * 1000)) ms")
            shot(app, "68-long-card-top", a)
            for _ in 0..<6 { app.swipeUp(velocity: .fast) }
            RunLoop.current.run(until: Date().addingTimeInterval(1))
            XCTAssertTrue(app.cardText(containing: "Paragraph ").exists)
            shot(app, "69-long-card-scrolled", a)
            app.terminate()
        }
    }

    @MainActor
    func testLargeDeckDefaultSize() {
        for a in appearances { run(size: nil, appearance: a) }
    }

    @MainActor
    func testLargeDeckLargestText() {
        for a in appearances { run(size: "UICTContentSizeCategoryAccessibilityXXXL", appearance: a) }
    }
}
