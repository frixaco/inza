// A large account on the device (`LargeAccount`: 20 000 notes in one deck
// plus 9 small decks). Each step records its time (`INZA-NUMBER`, collected
// by the pass report) and fails only when it is far beyond what a learner
// can wait.
// The UI part (scroll, Dynamic Type, iPad sizes) is in StressUITests.

import XCTest
@testable import Inza

@MainActor
final class StressTests: XCTestCase {
    private func time<T>(_ name: String, limit: TimeInterval, _ body: () async throws -> T) async rethrows -> T {
        let start = Date()
        let v = try await body()
        let t = Date().timeIntervalSince(start)
        recordNumber(name, t * 1000, "ms")
        XCTAssertLessThan(t, limit, name)
        return v
    }

    /// The deck list's numbers: the counts of every deck in one call
    /// (`deck_counts`) against one queue per deck.
    func testDeckListCounts() async throws {
        let (core, _) = try await LargeAccount.open()
        let decks = try await core.decks()
        XCTAssertEqual(decks.count, 10)
        let perDeck = try await time("deck list counts, one queue per deck", limit: 30) {
            var out: [String: DueCounts] = [:]
            for d in decks { out[d.id] = try await core.queue(decks: [d.id]).counts }
            return out
        }
        let one = try await time("deck list counts, deck_counts", limit: 10) { try await core.deckCounts() }
        XCTAssertEqual(one.mapValues(\.counts), perDeck, "deck_counts gives the same numbers")
        // The answers today and sizes of deck_counts agree with stats.
        for d in decks.prefix(2) {
            let stats = try await core.stats(decks: [d.id], days: 1)
            XCTAssertEqual(one[d.id]?.totalCards, stats.totalCards, d.id)
            XCTAssertEqual(one[d.id]?.reviewsToday, stats.reviewsToday, d.id)
        }
        let rows = try await time("deck list rows (decks, deck_counts)", limit: 3) { try await DeckListViewController.rows(core) }
        XCTAssertEqual(rows.map(\.cards).reduce(0, +), LargeAccount.notes + 9 * 50)
    }

    /// Reloads asked for in a row (pushes, answers) run as one more
    /// reload, so an answer waits for at most about one core call.
    func testDeckListReloadsDoNotHoldUpStudy() async throws {
        let (core, deck) = try await LargeAccount.open()
        let due = try await core.queue(decks: [deck]).main
        let card = try XCTUnwrap(due.first).cardId
        var start = Date()
        _ = try await core.stats(decks: [deck], days: 1)
        let oneCall = Date().timeIntervalSince(start)
        start = Date()
        _ = try await core.previewAnswers(card: card)
        let alone = Date().timeIntervalSince(start)

        let list = DeckListViewController()
        list.core = core
        list.loadViewIfNeeded()
        await eventually("the first reload ends", timeout: 60) { !list.loading }
        for _ in 0..<10 { list.reload() }
        try await Task.sleep(for: .milliseconds(100))
        start = Date()
        _ = try await core.previewAnswers(card: card)
        let busy = Date().timeIntervalSince(start)
        recordNumber("answer preview while the deck list reloads", busy * 1000, "ms")
        XCTAssertLessThan(busy, alone + 3 * oneCall, "the answer waited behind a queue of reloads")
        await eventually("the reloads end", timeout: 120) { !list.loading }
    }

    /// Searches of the large account return the right pages: the number
    /// of matches is counted here from the notes `writeDeck` writes.
    func testSearch() async throws {
        let (core, deck) = try await LargeAccount.open()
        let matching = (0..<LargeAccount.notes).filter { i in
            "Question \(i) about item \(i * 7)".contains("1234") || "Answer \(i)".contains("1234")
        }.count
        for (name, query, total) in [("search all, 500 rows", SearchQuery(limit: 500), LargeAccount.notes + 9 * 50),
                                     ("search text '1234'", SearchQuery(text: "1234", limit: 500), matching),
                                     ("search text, no match", SearchQuery(text: "zzzz-nothing", limit: 500), 0)] {
            let page = try await time(name, limit: 5) { try await core.search(query) }
            XCTAssertEqual(page.total, total, name)
            XCTAssertEqual(page.rows.count, min(total, 500), name)
        }
        let new = try await time("search state new in deck", limit: 5) { try await core.search(SearchQuery(deck: deck, state: "new", limit: 500)) }
        XCTAssertEqual(new.rows.count, 500)
        XCTAssertTrue(new.rows.allSatisfy { $0.phase == .new && $0.deckId == deck })
    }

    /// Study: the queue, one card shown front and back, and an answer,
    /// 20 times.
    func testStudy() async throws {
        let (core, deck) = try await LargeAccount.open()
        _ = try await time("study queue of the large deck", limit: 5) { try await core.queue(decks: [deck]) }
        let start = Date()
        for _ in 0..<20 {
            let due = try await core.queue(decks: [deck]).main
            let card = try XCTUnwrap(due.first).cardId
            _ = try await core.show(card: card, back: false)
            _ = try await core.show(card: card, back: true)
            _ = try await core.answer(card: card, grade: 3, durationMs: 1000, decks: [deck])
        }
        let each = Date().timeIntervalSince(start) / 20
        recordNumber("study step (queue, front, back, answer)", each * 1000, "ms")
        // A hang guard: 1.0 s with the release core, 2.7 s with the debug one.
        XCTAssertLessThan(each, 5)
        recordNumber("memory footprint after study", memoryMB().footprint, "MB")
    }

    /// The first sync of the large account to the server, and a second
    /// device that pulls it. Skipped without a server.
    func testSyncOfALargeAccount() async throws {
        let server = try testServer()
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let account = "ios-stress-\(UUID().uuidString)"
        let a = try await TestDevice(dir: dir, name: "a", account: account, server: server)
        let b = try await TestDevice(dir: dir, name: "b", account: account, server: server)
        defer { a.destroy(); b.destroy() }
        for n in [2_000, 5_000] {
            let deck = try await importDeck(at: try writeDeck(in: dir, id: "stress/sync\(n)", title: "Sync \(n)", count: n), into: a.core)
            var start = Date()
            try await a.sync.sync()
            recordNumber("push \(n) new notes", Date().timeIntervalSince(start), "s")
            start = Date()
            try await b.sync.sync()
            recordNumber("pull \(n) new notes", Date().timeIntervalSince(start), "s")
            let cards = try await b.core.stats(decks: [deck], days: 1).totalCards
            XCTAssertEqual(cards, n)
        }
    }
}
