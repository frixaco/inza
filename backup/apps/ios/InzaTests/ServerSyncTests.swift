// The sync controller and the media provider against the dev server from
// scripts/test-ios.sh (`TEST_RUNNER_INZA_SYNC_SERVER`): a token the server
// refuses, a delete on one device and an edit on another, and an image
// that waits for its blob. Each test uses new accounts. Skipped without a
// server.

import UIKit
import XCTest
@testable import Inza

@MainActor
final class ServerSyncTests: XCTestCase {
    private var dir: URL!
    private var server: URL!
    private var devices: [TestDevice] = []

    override func setUp() async throws {
        server = try testServer()
        dir = try temporaryDirectory()
    }

    override func tearDown() async throws {
        devices.forEach { $0.destroy() }
        devices = []
        if let dir { try? FileManager.default.removeItem(at: dir) }
    }

    private func device(_ name: String, account: String) async throws -> TestDevice {
        let d = try await TestDevice(dir: dir, name: name, account: account, server: server)
        devices.append(d)
        return d
    }

    /// The server answers 401 for a token it does not accept; the app
    /// gets a new one and syncs.
    func testTokenTheServerRefusesIsRenewed() async throws {
        let a = try await device("a", account: "ios-401-\(UUID().uuidString)")
        a.sync.settings.credential = Credential(accessToken: "not-a-token", expires: .distantFuture)
        _ = try await importSample(into: a.core)
        let text = try await a.sync.sync()
        XCTAssertEqual(text, "Up to date")
        XCTAssertNotEqual(a.sync.settings.credential?.accessToken, "not-a-token")
    }

    /// SYNC §6.3: A deletes a note, B edits it before it hears of the
    /// delete. B sees "deleted on one device, edited on another"; restore
    /// with the edit brings the note back with B's text on both devices.
    func testDeleteAgainstEditRestoresWithTheEdit() async throws {
        let account = "ios-delete-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importSample(into: a.core)
        try await a.sync.sync()
        let b = try await device("b", account: account)
        try await b.sync.sync()

        let key = "example/kaishi:oxygen"
        try await a.core.deleteNote(key: key)
        try await a.sync.sync()
        let view = try await b.core.note(key: key)
        var note = try XCTUnwrap(view["note"])
        note["prompt"] = [["html": "Edited on B"]]
        try await b.core.editNote(key: key, note: note)
        try await b.sync.sync()

        let conflicts = try await b.core.syncIssues().conflicts
        let conflict = try XCTUnwrap(conflicts.first)
        XCTAssertEqual(conflict.kind, "edit_on_deleted")
        var resolution = ConflictResolution()
        for f in conflict.fields { resolution.picks[f.fieldId] = .proposed }
        resolution.restore = true
        try await b.core.resolve(conflict: conflict.id, resolution)
        try await b.sync.sync()
        try await a.sync.sync()

        for store in [a.core, b.core] {
            let saved = try await store.note(key: key)
            XCTAssertEqual(saved["note"]?["prompt"]?.editableHTML, "Edited on B")
            let open = try await store.syncIssues().conflicts
            XCTAssertTrue(open.isEmpty)
            let new = try await store.queue(decks: [deck]).counts.new
            XCTAssertEqual(new, 7, "the restored note is back in study")
        }
    }

    /// A sync that pulls another device's change refuses undo (ABOUT:
    /// undo takes back only the app's own last change, and is refused
    /// after a sync changed the account): the answer stays, and the
    /// notice says why. A sync that pulls nothing keeps undo.
    func testUndoIsRefusedAfterASyncPulledAnotherDevicesChange() async throws {
        let account = "ios-undo-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importSample(into: a.core)
        try await a.sync.sync()
        let b = try await device("b", account: account)
        try await b.sync.sync()

        let session = StudySession(core: a.core, decks: [deck])
        var notices: [StudySession.Notice] = []
        session.onNotice = { notices.append($0) }
        try await session.start()
        try await session.reveal(typed: [:])
        try await session.answer(3)
        try await a.sync.sync()
        let kept = await a.core.undoLabel()
        XCTAssertEqual(kept, "Answer", "pushing the answer changes nothing else")
        let key = "example/kaishi:oxygen"
        let view = try await b.core.note(key: key)
        var note = try XCTUnwrap(view["note"])
        note["prompt"] = [["html": "Edited on B"]]
        try await b.core.editNote(key: key, note: note)
        try await b.sync.sync()
        try await a.sync.sync()
        let pulled = try await a.core.note(key: key)
        XCTAssertEqual(pulled["note"]?["prompt"]?.editableHTML, "Edited on B", "A pulled B's edit")
        let label = await a.core.undoLabel()
        XCTAssertNil(label, "a pulled change of another device takes undo away")

        try await session.undo()
        XCTAssertEqual(notices, [.notUndone("Not undone: another program or a sync changed this account after your last change here. Undo takes back only your own last change.")])
        XCTAssertEqual(session.answered, 1)
        let new = try await a.core.queue(decks: [deck]).counts.new
        XCTAssertEqual(new, 6)
    }

    /// SYNC §9.5: the server rejects a change (here the import group of
    /// a note whose ID is over 1 KiB, `MAX_ID_BYTES`), so the server's
    /// value stays and this device's change is gone everywhere else.
    /// Sync issues list the reason once with the number of changes, and
    /// what the lost note held, so the learner can write it again. Before,
    /// the app listed one row per rejected event with only its number.
    func testRejectedChangeShowsWhatItLost() async throws {
        let a = try await device("a", account: "ios-rejected-\(UUID().uuidString)")
        let long = String(repeating: "n", count: 1100)
        let package = try writeDeck(in: dir, id: "rejected/long", title: "Long IDs", count: 1) { _ in
            "  - {id: \(long), type: prompt_response, prompt: \"The lost prompt\", answer: The lost answer}\n"
        }
        try await importDeck(at: package, into: a.core)
        try await a.sync.sync()
        let rejected = try await a.core.syncIssues().rejected
        XCTAssertGreaterThan(rejected.count, 1, "the whole import group")
        let note = try XCTUnwrap(rejected.compactMap(\.lost).first { $0.recordType == "note" })
        XCTAssertTrue(note.recordId.hasSuffix(long))
        XCTAssertEqual(SyncIssuesViewController.lostText(note), "Prompt: The lost prompt · Answer: The lost answer")

        let vc = SyncIssuesViewController()
        vc.core = a.core
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
        window.windowScene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        window.rootViewController = UINavigationController(rootViewController: vc)
        window.isHidden = false
        defer { window.isHidden = true }
        await eventually("the lost note on screen", timeout: 10) {
            vc.view.labels.contains { $0.text == "Prompt: The lost prompt · Answer: The lost answer" }
        }
        let reasons = Set(rejected.map(\.reason))
        let rows = vc.view.labels.filter { label in reasons.contains(label.text ?? "") }
        XCTAssertEqual(rows.count, reasons.count, "one row per reason")
        XCTAssertTrue(vc.view.labels.contains { $0.text == "\(rejected.count) changes" })
    }

    /// Two devices edit the same 120 notes offline (a find and replace on
    /// each): 120 open conflicts. Sync issues drew a card with both
    /// versions of every field for each of them, and again after each
    /// resolve; it now draws the first 50 and says how many more wait.
    func testManyConflictsShowTheFirstFifty() async throws {
        let account = "ios-many-conflicts-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importDeck(at: try writeDeck(in: dir, id: "many/conflicts", title: "Many", count: 120), into: a.core)
        try await a.sync.sync()
        let b = try await device("b", account: account)
        try await b.sync.sync()
        for (device, text) in [(a, "From A"), (b, "From B")] {
            for i in 0..<120 {
                let key = "\(deck):n\(i)"
                let view = try await device.core.note(key: key)
                var note = try XCTUnwrap(view["note"])
                note["prompt"] = [["html": .string("\(text) \(i)")]]
                try await device.core.editNote(key: key, note: note)
            }
        }
        try await a.sync.sync()
        try await b.sync.sync()
        let open = try await b.core.syncIssues().conflicts.count
        XCTAssertEqual(open, 120)

        let vc = SyncIssuesViewController()
        vc.core = b.core
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
        window.windowScene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        window.rootViewController = UINavigationController(rootViewController: vc)
        window.isHidden = false
        defer { window.isHidden = true }
        let start = Date()
        await eventually("the conflicts on screen", timeout: 20) { vc.view.labels.contains { $0.text == "Edited on two devices" } }
        recordNumber("sync issues, 120 conflicts: first draw", Date().timeIntervalSince(start) * 1000, "ms")
        let cards = vc.view.labels.filter { $0.text == "Edited on two devices" }
        XCTAssertEqual(cards.count, 50)
        XCTAssertTrue(vc.view.labels.contains { $0.text == "… and 70 more conflicts" })
    }

    /// SYNC §10: B has the note before A uploaded the image. The card shows
    /// a placeholder; after the next sync, the image appears.
    func testImageAppearsAfterItsBlobIsUploaded() async throws {
        let account = "ios-media-wait-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        _ = try await importSample(into: a.core)
        // Events only, no media yet.
        let maybeTransport = await a.sync.transport()
        let transport = try XCTUnwrap(maybeTransport)
        _ = try await a.core.run { try $0.sync(http: transport) }

        let b = try await device("b", account: account)
        _ = try await b.core.run { [transport] in try $0.sync(http: transport) }
        let rows = try await b.core.search(SearchQuery(text: "私")).rows
        let card = try XCTUnwrap(rows.first { $0.variant.isEmpty })
        let shown = try await b.core.show(card: card.cardId, back: true)
        let src = "assets/images/jikosyoukai_man.webp"
        XCTAssertEqual(shown.media[src]?.available, false)

        let provider = CoreMediaProvider(core: b.core, sync: b.sync)
        provider.media = shown.media
        var images: [UIImage?] = []
        provider.loadImage(src: src) { images.append($0) }
        await eventually("the fetch finds no blob and the image waits", timeout: 15) { provider.waiting[src]?.count == 1 }
        XCTAssertTrue(images.isEmpty, "no blob on the server yet: the placeholder stays")

        try await a.sync.sync() // uploads the media
        NotificationCenter.default.post(name: SyncController.didFinish, object: nil)
        await eventually("the image after the sync", timeout: 15) { images.count == 1 }
        XCTAssertNotNil(images.first ?? nil)
        XCTAssertGreaterThan(images.first??.size.width ?? 0, 0)
    }
}
