// XCTest performance tests of the hot paths, with baselines in
// Inza.xcodeproj/xcshareddata/xcbaselines (a run 50 % slower than its
// baseline fails; the margin is wide because the test Mac is shared).
//
// - The painter: a 1500-paragraph card, a 100 × 8 table, and every shared
//   fixture, built, laid out and drawn at the phone width.
// - Study on a 20 000-note deck: the core calls of one study step, as
//   `StudySession` makes them.
// - The deck list rows of that account.

import InzaCardView
import UIKit
import XCTest
@testable import Inza

@MainActor
final class PerformanceTests: XCTestCase {
    nonisolated(unsafe) private static var big: (dir: URL, core: AppCore, deck: String)?

    override class func tearDown() {
        if let dir = big?.dir { try? FileManager.default.removeItem(at: dir) }
        big = nil
        super.tearDown()
    }

    /// 20 000 notes in one deck plus 9 decks of 50, imported once.
    private func account() async throws -> (core: AppCore, deck: String) {
        if let b = Self.big { return (b.core, b.deck) }
        let dir = try temporaryDirectory()
        let core = makeCore(in: dir)
        let deck = try await importDeck(at: try writeDeck(in: dir, id: "perf/big", title: "Big", count: 20_000), into: core)
        for i in 0..<9 {
            try await importDeck(at: try writeDeck(in: dir, id: "perf/small\(i)", title: "Small \(i)", count: 50), into: core)
        }
        Self.big = (dir, core, deck)
        return (core, deck)
    }

    /// The front of a card whose prompt is `html`.
    private func card(_ html: String) async throws -> Card {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let core = makeCore(in: dir)
        let package = try writeDeck(in: dir, id: "perf/card", title: "Card", count: 1) { _ in
            "  - id: c\n    type: prompt_response\n    prompt: |\n        \(html)\n    answer: A\n"
        }
        let deck = try await importDeck(at: package, into: core)
        let query: [String: any Sendable] = ["deck": deck, "limit": 1]
        let rows = try await core.call("search", ["query": query], as: [CardRow].self)
        let row = try XCTUnwrap(rows.first)
        return try await core.show(card: row.cardId, back: false).card
    }

    private var window: UIWindow {
        get throws { try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap(\.windows).first) }
    }

    /// Builds `cards`, lays them out at 358 pt in the window, and draws the
    /// top 2400 pt of each.
    private func paint(_ cards: [Card], in window: UIWindow) {
        for card in cards {
            let stage = UIView(frame: CGRect(x: 0, y: 0, width: 390, height: 2432))
            stage.clipsToBounds = true
            var config = CardConfiguration()
            config.math = CoreMathRenderer.shared
            let view = CardView(card: card, configuration: config)
            stage.addSubview(view)
            window.addSubview(stage)
            let height = ceil(view.sizeThatFits(CGSize(width: 358, height: 0)).height)
            view.frame = CGRect(x: 16, y: 16, width: 358, height: height)
            stage.layoutIfNeeded()
            // The layers draw on the CPU, as for the screen; a snapshot with
            // `drawHierarchy(afterScreenUpdates:)` would add a screen commit.
            let format = UIGraphicsImageRendererFormat()
            format.scale = 2
            _ = UIGraphicsImageRenderer(bounds: stage.bounds, format: format).image { context in
                stage.layer.render(in: context.cgContext)
            }
            stage.removeFromSuperview()
        }
    }

    /// Runs `body` off the main actor and waits for it. (Main-actor work
    /// does not run while a measure block waits on the main thread.)
    private func block(_ body: @escaping @Sendable () async throws -> Void) {
        let done = DispatchSemaphore(value: 0)
        Task.detached {
            do { try await body() } catch { XCTFail("\(error)") }
            done.signal()
        }
        XCTAssertEqual(done.wait(timeout: .now() + 60), .success, "timed out")
    }

    private var options: XCTMeasureOptions {
        let o = XCTMeasureOptions()
        o.iterationCount = 5
        return o
    }

    func testPaintLongCard() async throws {
        let html = (0..<1500).map { "<p>Paragraph \($0): the quick brown fox jumps over the lazy dog.</p>" }.joined()
        let card = try await card(html)
        let window = try window
        measure(metrics: [XCTClockMetric(), XCTMemoryMetric()], options: options) { paint([card], in: window) }
    }

    func testPaintBigTable() async throws {
        let html = "<table>" + (0..<100).map { r in "<tr>" + (0..<8).map { "<td>r\(r)c\($0)</td>" }.joined() + "</tr>" }.joined() + "</table>"
        let card = try await card(html)
        let window = try window
        measure(metrics: [XCTClockMetric()], options: options) { paint([card], in: window) }
    }

    /// Every side of every shared fixture: the cards a learner usually sees.
    func testPaintFixtures() throws {
        let cards = try Fixture.loadAll().flatMap { $0.sides.map(\.card) }
        XCTAssertGreaterThan(cards.count, 20)
        let window = try window
        measure(metrics: [XCTClockMetric()], options: options) { paint(cards, in: window) }
    }

    /// The core calls of one study step on the 20 000-note deck, as
    /// `StudySession` makes them: reveal (the back and the grade
    /// intervals), then Good (the answer, which returns the next card and
    /// the counts, the undo label, and the next front).
    func testStudyStep() async throws {
        let (core, deck) = try await account()
        final class Current: @unchecked Sendable { var card = "" }
        let current = Current()
        current.card = try await core.queue(decks: [deck]).main[0].cardId
        _ = try await core.show(card: current.card, back: false)
        measure(metrics: [XCTClockMetric()], options: options) {
            block {
                _ = try await core.show(card: current.card, back: true)
                _ = try await core.previewAnswers(card: current.card)
                let result = try await core.answer(card: current.card, grade: 3, durationMs: 1000, decks: [deck])
                _ = await core.undoLabel()
                current.card = try XCTUnwrap(result.next).cardId
                _ = try await core.show(card: current.card, back: false)
            }
        }
    }

    /// The deck list's first numbers (decks and their counts) for the
    /// large account.
    func testDeckListRows() async throws {
        let (core, _) = try await account()
        measure(metrics: [XCTClockMetric()], options: options) {
            block {
                let rows = try await DeckListViewController.rows(core)
                XCTAssertEqual(rows.count, 10)
            }
        }
    }
}
