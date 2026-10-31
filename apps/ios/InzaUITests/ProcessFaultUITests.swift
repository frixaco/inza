// The app is killed or sent to the background in the middle of work: an
// import of a large deck (DECK §11: "if the app closes, the previous
// version stays complete"; never a half-updated deck), and a sync (SYNC
// §8.5: a crash at any step is safe; §8.7: pending changes go at once when
// the app leaves). The deck comes in with the `-importPath` launch
// argument. The sync tests need the dev server and the fault proxy from
// scripts/test-ios.sh; the proxy holds the sync where the test needs it.

import XCTest

final class ProcessFaultUITests: XCTestCase {
    /// Enough notes that the import outlasts the launch: with the release
    /// core 20 000 notes imported in about 1 s, before `launch()` returned.
    private let notes = 50_000
    /// The sync tests: an import group of a few batches. (The server
    /// checks a pending import group with a query that slows down as the
    /// group grows, see the pass 3 report.)
    private let syncNotes = 3_000

    override func setUp() {
        continueAfterFailure = false
    }

    /// A deck folder with `count` short notes, 1000 per file.
    private func writeDeck(id: String, count: Int) throws -> URL {
        let root = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("deck-\(UUID().uuidString)", isDirectory: true)
        let dir = root.appendingPathComponent("notes", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        try "format: open-deck\nid: \(id)\ntitle: Big deck\n".write(to: root.appendingPathComponent("deck.yaml"), atomically: true, encoding: .utf8)
        for start in stride(from: 0, to: count, by: 1000) {
            var yaml = "notes:\n"
            for i in start..<min(count, start + 1000) {
                yaml += "  - {id: n\(i), type: prompt_response, prompt: \"Question \(i)\", answer: \"Answer \(i)\"}\n"
            }
            try yaml.write(to: dir.appendingPathComponent(String(format: "%05d.yaml", start / 1000)), atomically: true, encoding: .utf8)
        }
        return root
    }

    /// The row of the big deck, if the deck list shows it.
    @MainActor
    private func bigRow(_ app: XCUIApplication) -> XCUIElement { app.deckRow("Big deck") }

    /// Killed at several points of the import: after each kill the deck
    /// is either absent or whole; the last launch finishes the import.
    @MainActor
    func testKillDuringImport() throws {
        let deck = try writeDeck(id: "faults/kill-import", count: notes)
        var outcomes: [String] = []
        for (i, wait) in [0.0, 1.0, 2.5].enumerated() {
            let app = launch(reset: i == 0, ["-importPath", deck.path])
            Thread.sleep(forTimeInterval: wait)
            app.terminate()
            let again = launch(reset: false)
            XCTAssertTrue(again.navigationBars["Decks"].appears(within: 15))
            let row = bigRow(again)
            let empty = again.buttons["Add the sample deck"]
            waitUntil(15, "the deck or the empty list") { row.exists || empty.exists }
            if row.exists {
                waitUntil(60, "a whole deck") { (row.value as? String)?.hasSuffix("\(notes) cards.") ?? false }
                outcomes.append("whole")
            } else {
                outcomes.append("absent")
            }
            again.terminate()
            if outcomes.last == "whole" { break }
        }
        print("INZA-NUMBER kill during import: \(outcomes.joined(separator: ", "))")
        XCTAssertTrue(outcomes.contains("absent"), "at least one kill came during the import")
        // A clean import after the kills.
        let app = launch(reset: false, outcomes.last == "whole" ? [] : ["-importPath", deck.path])
        let row = bigRow(app)
        XCTAssertTrue(row.appears(within: 120))
        // The card count shows when the deck list has read it.
        waitUntil(60, "the whole deck") { (row.value as? String)?.hasSuffix("\(notes) cards.") ?? false }
        app.terminate()
    }

    @MainActor
    private func serverNotes(_ api: ServerAPI, _ deck: String) -> Int {
        (((try? api.op("note_page", ["query": ["deck": deck, "limit": 1]])) as? [String: Any])?["total"] as? Int) ?? 0
    }

    /// The app is signed in through the fault proxy, and its import's sync
    /// is stalled (`FaultProxy.stallTheFirstLargeSync`).
    @MainActor
    private func importStalled(_ api: ServerAPI, _ proxy: FaultProxy, deck: URL) -> XCUIApplication {
        let before = proxy.stalled
        let app = launch(["-devSignIn", api.account, "-server", proxy.server.absoluteString, "-importPath", deck.path])
        waitUntil(120, "the import's sync stops at the proxy") { proxy.stalled == before + 1 }
        return app
    }

    /// Killed in the middle of the sync, after the server stored the
    /// first batch of the import and before the app read the reply (SYNC
    /// §8.5): the next launch sends the same events again and the rest;
    /// the server has each note once. The import is one event group over
    /// several batches, so the server shows its notes only when the whole
    /// group is there.
    @MainActor
    func testKillDuringSync() throws {
        let id = "faults/kill-sync"
        let api = try ServerAPI.fromEnvironment(account: "ios-ui-kill-sync-\(UUID().uuidString)")
        let proxy = try FaultProxy.fromEnvironment()
        try proxy.offline(false)
        defer { try? proxy.offline(false) }
        try proxy.stallTheFirstLargeSync("down")
        let app = importStalled(api, proxy, deck: try writeDeck(id: id, count: syncNotes))
        app.terminate()
        XCTAssertEqual(serverNotes(api, id), 0, "the import group is not complete on the server")

        try proxy.offline(false)
        let again = launch(reset: false, ["-devSignIn", api.account, "-server", proxy.server.absoluteString])
        waitUntil(60, "the rest reaches the server") { serverNotes(api, id) >= syncNotes }
        XCTAssertEqual(serverNotes(api, id), syncNotes, "each note once")
        again.terminate()
    }

    /// Sent to the background in the middle of the sync: the sync goes on
    /// (in a background task): the server gets the import only after the
    /// app left the screen. (A simulator does not suspend an app in the
    /// background, so only a device shows a missing background task.)
    @MainActor
    func testBackgroundDuringSync() throws {
        let id = "faults/bg-sync"
        let api = try ServerAPI.fromEnvironment(account: "ios-ui-bg-sync-\(UUID().uuidString)")
        let proxy = try FaultProxy.fromEnvironment()
        try proxy.offline(false)
        defer { try? proxy.offline(false) }
        try proxy.stallTheFirstLargeSync("up")
        let app = importStalled(api, proxy, deck: try writeDeck(id: id, count: syncNotes))
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10), "the app went to the background")
        XCTAssertEqual(serverNotes(api, id), 0, "the request is still halfway")
        try proxy.release()
        let started = Date()
        waitUntil(60, "the server gets the deck while the app is in the background") { serverNotes(api, id) >= syncNotes }
        print("INZA-NUMBER background sync finished after: \(Date().timeIntervalSince(started)) s")
        XCTAssertEqual(serverNotes(api, id), syncNotes)
        app.terminate()
    }
}
