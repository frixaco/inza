// XCTest performance tests of the hot paths, with baselines in
// Inza.xcodeproj/xcshareddata/xcbaselines (a run 50 % slower than its
// baseline fails; the margin is wide because the test Mac is shared).
//
// - The painter: a 1500-paragraph card, a 100 × 8 table, and every shared
//   fixture, built, laid out and drawn at the phone width.
// - Study on a 20 000-note deck: the core calls of one study step, as
//   `StudySession` makes them.
// - The deck list rows of that account, and scrolling Browse through 500
//   of its cards.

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
        let rows = try await core.search(SearchQuery(deck: deck, limit: 1)).rows
        let row = try XCTUnwrap(rows.first)
        return try await core.show(card: row.cardId, back: false).card
    }

    private var window: UIWindow {
        get throws { try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap(\.windows).first) }
    }

    /// Shows each card as study does: in a phone-sized scroll view in the
    /// window, laid out at 358 pt, then committed, which draws the layers
    /// that need it.
    private func paint(_ cards: [Card], in window: UIWindow) {
        for card in cards {
            let scroll = UIScrollView(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
            var config = CardConfiguration()
            config.math = CoreMathRenderer.shared
            let view = CardView(card: card, configuration: config)
            scroll.addSubview(view)
            window.addSubview(scroll)
            let height = ceil(view.sizeThatFits(CGSize(width: 358, height: 0)).height)
            view.frame = CGRect(x: 16, y: 16, width: 358, height: height)
            scroll.contentSize = CGSize(width: 390, height: height + 32)
            scroll.layoutIfNeeded()
            CATransaction.flush()
            scroll.removeFromSuperview()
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
        measure(metrics: [XCTClockMetric()], options: options) { paint([card], in: window) }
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

    /// Browse on the large account: its first 500 items (pages already
    /// loaded), scrolled from top to bottom in steps of 300 pt. Each step
    /// lays out and commits, as a frame of a scroll does.
    func testScrollBrowse() async throws {
        let (core, _) = try await account()
        let browse = BrowseViewController(deckId: nil)
        browse.core = core
        let nav = UINavigationController(rootViewController: browse)
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
        window.windowScene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        window.rootViewController = nav
        window.isHidden = false
        defer { window.isHidden = true }
        let list = try XCTUnwrap(browse.collectionView)
        await eventually("Browse shows its cards", timeout: 30) { !browse.loading && list.numberOfItems(inSection: 0) > 500 }
        for item in stride(from: 0, to: 500, by: BrowseViewController.pageSize) {
            list.scrollToItem(at: IndexPath(item: item, section: 0), at: .top, animated: false)
            list.layoutIfNeeded()
            await eventually("the page of item \(item) loads", timeout: 30) { !browse.loading }
        }
        list.scrollToItem(at: IndexPath(item: 499, section: 0), at: .top, animated: false)
        list.layoutIfNeeded()
        let end = try XCTUnwrap(list.layoutAttributesForItem(at: IndexPath(item: 499, section: 0))).frame.maxY
        measure(metrics: [XCTClockMetric()], options: options) {
            var y: CGFloat = -list.adjustedContentInset.top
            while y < end - list.bounds.height {
                y += 300
                list.contentOffset.y = y
                list.layoutIfNeeded()
                CATransaction.flush()
            }
            list.contentOffset.y = -list.adjustedContentInset.top
            list.layoutIfNeeded()
        }
    }
}
