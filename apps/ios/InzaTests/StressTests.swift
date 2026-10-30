// A large account on the device: 20 000 notes in one deck plus 9 small
// decks. Each step records its time (`INZA-NUMBER`, collected by the pass
// report) and fails only when it is far beyond what a learner can wait.
// The UI part (scroll, Dynamic Type, iPad sizes) is in StressUITests.

import XCTest
@testable import Inza

/// This process's memory in MB: the footprint, which iOS counts against
/// an app's memory limit (Xcode's memory gauge), and the resident size,
/// which also counts the shared system libraries the process maps.
func memoryMB() -> (footprint: Double, resident: Double) {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
    let r = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) }
    }
    guard r == KERN_SUCCESS else { return (0, 0) }
    return (Double(info.phys_footprint) / 1_048_576, Double(info.resident_size) / 1_048_576)
}

@MainActor
final class StressTests: XCTestCase {
    private static let big = 20_000
    nonisolated(unsafe) private static var shared: (dir: URL, core: AppCore, deck: String)?

    /// One large account for all tests of this class (the import is the
    /// slow part).
    private func account() async throws -> (core: AppCore, deck: String) {
        if let s = Self.shared { return (s.core, s.deck) }
        let dir = try temporaryDirectory()
        let core = makeCore(in: dir)
        let package = try writeDeck(in: dir, id: "stress/big", title: "Big", count: Self.big)
        let before = memoryMB()
        var start = Date()
        let prepared = try prepareImport(path: package.path)
        recordNumber("prepare 20000 notes", Date().timeIntervalSince(start), "s")
        start = Date()
        let json = try await core.run { try $0.applyImport(package: prepared, choicesJson: ImportChoices().json) }
        let deck = try AppCore.decode(ImportReport.self, json).deckId
        recordNumber("import 20000 notes", Date().timeIntervalSince(start), "s")
        for i in 0..<9 {
            try await importDeck(at: try writeDeck(in: dir, id: "stress/small\(i)", title: "Small \(i)", count: 50), into: core)
        }
        let size = (try? FileManager.default.attributesOfItem(atPath: core.url.path)[.size] as? Int) ?? 0
        recordNumber("database size", Double(size) / 1_048_576, "MB")
        Self.shared = (dir, core, deck)
        // The account in use: its study queue and a search are read once.
        _ = try await core.queue(decks: [deck])
        _ = try await core.search(SearchQuery(limit: BrowseViewController.pageSize))
        let open = memoryMB()
        recordNumber("memory footprint with the large account open", open.footprint, "MB")
        recordNumber("memory footprint growth from the import to the open account", open.footprint - before.footprint, "MB")
        recordNumber("resident memory with the large account open", open.resident, "MB")
        return (core, deck)
    }

    override class func tearDown() {
        if let dir = shared?.dir { try? FileManager.default.removeItem(at: dir) }
        shared = nil
        super.tearDown()
    }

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
        let (core, _) = try await account()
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
        XCTAssertEqual(rows.map(\.cards).reduce(0, +), Self.big + 9 * 50)
    }

    /// Reloads asked for in a row (pushes, answers) run as one more
    /// reload, so an answer waits for at most about one core call.
    func testDeckListReloadsDoNotHoldUpStudy() async throws {
        let (core, deck) = try await account()
        let card = try await core.queue(decks: [deck]).main[0].cardId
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

    func testSearch() async throws {
        let (core, deck) = try await account()
        for (name, query) in [("search all, 500 rows", SearchQuery(limit: 500)),
                              ("search text '1234'", SearchQuery(text: "1234", limit: 500)),
                              ("search text, no match", SearchQuery(text: "zzzz-nothing", limit: 500)),
                              ("search state new in deck", SearchQuery(deck: deck, state: "new", limit: 500))] {
            let rows = try await time(name, limit: 5) { try await core.search(query).rows }
            XCTAssertLessThanOrEqual(rows.count, 500)
        }
    }

    /// Study: the queue, one card shown front and back, and an answer,
    /// 20 times.
    func testStudy() async throws {
        let (core, deck) = try await account()
        _ = try await time("study queue of the large deck", limit: 5) { try await core.queue(decks: [deck]) }
        let start = Date()
        for _ in 0..<20 {
            let card = try await core.queue(decks: [deck]).main[0].cardId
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
