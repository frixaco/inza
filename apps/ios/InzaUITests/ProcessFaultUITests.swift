// The app is killed or sent to the background in the middle of work: an
// import of a large deck (DECK §11: "if the app closes, the previous
// version stays complete"; never a half-updated deck), and a sync (SYNC
// §8.5: a crash at any step is safe; §8.7: pending changes go at once when
// the app leaves). The deck comes in with the `-importPath` launch
// argument. The sync tests need the dev server from scripts/test-ios.sh.

import XCTest

final class ProcessFaultUITests: XCTestCase {
    /// Enough notes that the import outlasts the launch: with the release
    /// core 20 000 notes imported in about 1 s, before `launch()` returned.
    private let notes = 50_000
    /// The sync tests use fewer notes: the server checks a pending import
    /// group with a query that slows down as the group grows (a 5000-note
    /// push takes about 27 s), see the pass 3 report.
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
            XCTAssertTrue(again.navigationBars["Decks"].waitForExistence(timeout: 15))
            let row = bigRow(again)
            if row.waitForExistence(timeout: 3) {
                waitUntil(60, "a whole deck") { (row.value as? String)?.hasSuffix("\(notes) cards.") ?? false }
                outcomes.append("whole")
            } else {
                XCTAssertTrue(again.buttons["Add the sample deck"].exists, "no deck at all")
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
        XCTAssertTrue(row.waitForExistence(timeout: 120))
        // The card count shows when the deck list has read it.
        waitUntil(60, "the whole deck") { (row.value as? String)?.hasSuffix("\(notes) cards.") ?? false }
        app.terminate()
    }

    /// Imports the big deck while signed in and waits until it is on
    /// screen; its sync starts 2 s later.
    @MainActor
    private func importedSignedIn(_ api: ServerAPI, deck: URL) -> XCUIApplication {
        let app = launch(api.signIn + ["-importPath", deck.path])
        XCTAssertTrue(bigRow(app).waitForExistence(timeout: 120))
        XCTAssertTrue(app.navigationBars["Decks"].exists)
        return app
    }

    @MainActor
    private func serverNotes(_ api: ServerAPI, _ deck: String) -> Int {
        ((try? api.op("deck_notes", ["id": deck])) as? [Any])?.count ?? 0
    }

    /// Killed in the middle of the sync: the next launch sends the rest;
    /// the server has each note once. The import is one event group, so
    /// the server shows its notes only when the whole group is there: a
    /// kill in the middle leaves it at 0. Kills later and later until one
    /// comes before the end.
    @MainActor
    func testKillDuringSync() throws {
        // The deck row shows only after the sync (the deck list waits
        // behind it on the core queue), so the kills count from launch.
        // More notes than the other sync test, and early kills: with the
        // release core, 10 000 notes reached the server before `launch()`
        // returned.
        let notes = 30_000
        let deck = try writeDeck(id: "faults/kill-sync", count: notes)
        for (i, wait) in [0.0, 0.5, 1.0, 2.0, 3.5, 5.0].enumerated() {
            let api = try ServerAPI.fromEnvironment(account: "ios-ui-kill-sync-\(i)-\(UUID().uuidString)")
            let id = "faults/kill-sync"
            let app = launch(api.signIn + ["-importPath", deck.path])
            Thread.sleep(forTimeInterval: wait)
            app.terminate()
            let before = serverNotes(api, id)
            print("INZA-NUMBER kill during sync, \(wait) s after launch: server had \(before) of \(notes) notes")
            guard before < notes else { continue }
            let again = launch(reset: false, api.signIn)
            // Killed before the import ended: nothing to send; a later kill.
            guard bigRow(again).waitForExistence(timeout: 120) else {
                again.terminate()
                continue
            }
            waitUntil(120, "the rest reaches the server") { serverNotes(api, id) >= notes }
            XCTAssertEqual(serverNotes(api, id), notes, "each note once")
            again.terminate()
            return
        }
        XCTFail("every kill came after the sync ended")
    }

    /// Sent to the background in the middle of the sync: the sync goes on
    /// in the background task and the server gets everything.
    @MainActor
    func testBackgroundDuringSync() throws {
        let api = try ServerAPI.fromEnvironment(account: "ios-ui-bg-sync-\(UUID().uuidString)")
        let id = "faults/bg-sync"
        let app = importedSignedIn(api, deck: try writeDeck(id: id, count: syncNotes))
        Thread.sleep(forTimeInterval: 2.6)
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10), "the app went to the background")
        let started = Date()
        waitUntil(60, "the server gets the deck while the app is in the background") { serverNotes(api, id) >= syncNotes }
        print("INZA-NUMBER background sync finished after: \(Date().timeIntervalSince(started)) s")
        XCTAssertEqual(serverNotes(api, id), syncNotes)
        app.terminate()
    }
}
