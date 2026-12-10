// Storage faults on the device: the account database is locked by another
// connection, the disk fills up in the middle of an import, the database
// cannot be opened for a while or is damaged, and a sync waits on a stuck
// server. Nothing may be half-written (DECK §11 "never a half-updated
// deck", SYNC §5.4), and the learner gets a message, not a crash or a hang.
//
// The full disk is a small disk image that the test script mounts
// (`TEST_RUNNER_INZA_FULL_DISK`); without it that test skips.

import SQLite3
import XCTest
@testable import Inza

@MainActor
final class StorageFaultTests: XCTestCase {
    private var dir: URL!

    override func setUp() async throws {
        dir = try temporaryDirectory()
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: dir)
    }

    /// Holds a write lock on `url` until `release`.
    private final class Lock {
        private var db: OpaquePointer?
        init(_ url: URL) throws {
            guard sqlite3_open(url.path, &db) == SQLITE_OK,
                  sqlite3_exec(db, "BEGIN EXCLUSIVE", nil, nil, nil) == SQLITE_OK else {
                throw XCTSkip("could not lock the database")
            }
        }
        func release() {
            sqlite3_exec(db, "ROLLBACK", nil, nil, nil)
            sqlite3_close(db)
            db = nil
        }
        deinit { release() }
    }

    /// A locked database: a write fails with a message (it does not hang
    /// and does not crash), the change is not half-applied, and the same
    /// write works after the lock goes.
    func testLockedDatabase() async throws {
        let core = makeCore(in: dir)
        let deck = try await importSample(into: core)
        let card = try await core.queue(decks: [deck]).main[0].cardId
        let lock = try Lock(core.url)

        let started = Date()
        do {
            _ = try await core.answer(card: card, grade: 3, durationMs: 1000, decks: [deck])
            XCTFail("answered on a locked database")
        } catch {
            XCTAssertEqual(error as? StoreError, .busy)
            XCTAssertEqual(describe(error), StoreError.busy.errorDescription, "the learner gets a plain message")
        }
        recordNumber("locked database: answer fails after", Date().timeIntervalSince(started), "s")
        XCTAssertLessThan(Date().timeIntervalSince(started), 10, "no hang")

        lock.release()
        let counts = try await core.queue(decks: [deck]).counts
        XCTAssertEqual(counts.learning, 0, "nothing half-applied")
        _ = try await core.answer(card: card, grade: 3, durationMs: 1000, decks: [deck])
        let after = try await core.queue(decks: [deck]).counts
        XCTAssertEqual(after.learning, 1)
    }

    /// The disk fills in the middle of an import: the import fails with
    /// a message; the earlier deck is whole and the new one is absent.
    func testDiskFullDuringImport() async throws {
        guard let disk = ProcessInfo.processInfo.environment["INZA_FULL_DISK"] else {
            throw XCTSkip("set TEST_RUNNER_INZA_FULL_DISK to a small mounted volume")
        }
        let volume = URL(fileURLWithPath: disk).appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: volume, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: volume) }
        let core = makeCore(in: volume)
        let small = try await importSample(into: core)
        // Fill the disk to about 1 MB free.
        let free = try XCTUnwrap(try volume.resourceValues(forKeys: [.volumeAvailableCapacityKey]).volumeAvailableCapacity)
        let filler = volume.appendingPathComponent("filler")
        FileManager.default.createFile(atPath: filler.path, contents: Data(count: max(0, free - 1_000_000)))

        let big = try writeDeck(in: dir, id: "faults/disk", title: "Too big", count: 8000)
        do {
            try await importDeck(at: big, into: core)
            XCTFail("imported 8000 notes into 1 MB")
        } catch {
            XCTAssertEqual(error as? StoreError, .full)
        }
        try FileManager.default.removeItem(at: filler)
        let decks = try await core.decks().map(\.id)
        XCTAssertEqual(decks, [small], "no half-imported deck")
        let cards = try await core.stats(decks: [small], days: 1).totalCards
        XCTAssertEqual(cards, 7)
    }

    /// A sync waits on a server that does not answer. Study goes on: the
    /// sync runs on its own connection, so an answer does not wait for it.
    func testStuckServerDoesNotHoldUpStudy() async throws {
        let core = makeCore(in: dir)
        let deck = try await importSample(into: core)
        let card = try await core.queue(decks: [deck]).main[0].cardId
        let release = DispatchSemaphore(value: 0)
        StubProtocol.reset()
        StubProtocol.handler = { _ in
            release.wait()
            throw URLError(.timedOut)
        }
        defer { StubProtocol.reset() }
        let transport = URLSessionTransport(base: URL(string: "http://stuck.invalid")!, token: "t", configuration: StubProtocol.configuration())
        let engine = SyncEngine.core(core)
        let sync = Task { try await engine.events(transport) }
        await eventually("the sync request reached the server") { !StubProtocol.requests.isEmpty }

        var answered = false
        let answer = Task {
            _ = try await core.answer(card: card, grade: 3, durationMs: 1000, decks: [deck])
            answered = true
        }
        await eventually("the answer finished while the sync waits") { answered }
        release.signal()
        _ = try? await sync.value
        try await answer.value
        let learning = try await core.queue(decks: [deck]).counts.learning
        XCTAssertEqual(learning, 1)
    }

    /// The database cannot be opened (here its folder cannot be made; on
    /// a phone, the device is still locked after a restart). Once the
    /// cause is gone, the next call opens it; no relaunch is needed.
    func testFailedOpenIsTriedAgain() async throws {
        let blocked = dir.appendingPathComponent("blocked")
        FileManager.default.createFile(atPath: blocked.path, contents: Data("a file, not a folder".utf8))
        let core = makeCore(in: blocked)
        do {
            _ = try await core.decks()
            XCTFail("opened a database in a file")
        } catch {}
        try FileManager.default.removeItem(at: blocked)
        let decks = try await core.decks()
        XCTAssertEqual(decks.count, 0)
    }

    /// The database file is not a database. Every call fails with a plain
    /// message; Start over moves it aside unchanged and opens an empty
    /// account.
    func testDamagedDatabaseMovesAside() async throws {
        let core = makeCore(in: dir)
        let junk = Data(repeating: 0x5A, count: 64 * 1024)
        try junk.write(to: core.url)
        do {
            _ = try await core.decks()
            XCTFail("read decks from a damaged file")
        } catch {
            XCTAssertEqual(error as? StoreError, .damaged)
        }
        let moved = try await core.moveAside(now: Date(timeIntervalSince1970: 1_800_000_000))
        XCTAssertEqual(moved.lastPathComponent, "account-damaged-1800000000.sqlite")
        XCTAssertEqual(try Data(contentsOf: moved), junk, "the damaged file is kept as it was")
        let decks = try await core.decks()
        XCTAssertEqual(decks.count, 0)
        let deck = try await importSample(into: core)
        let cards = try await core.stats(decks: [deck], days: 1).totalCards
        XCTAssertEqual(cards, 7)
    }
}
