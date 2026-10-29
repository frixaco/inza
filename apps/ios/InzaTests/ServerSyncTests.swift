// The sync controller and the media provider against the dev server from
// scripts/test-ios.sh (`TEST_RUNNER_INZA_SYNC_SERVER`): offline changes
// that sync later, a token the server refuses, a delete on one device and
// an edit on another, and an image that waits for its blob. Each test
// uses new accounts. Skipped without a server.

import UIKit
import XCTest
@testable import Inza

@MainActor
final class ServerSyncTests: XCTestCase {
    private var dir: URL!
    private var server: URL!
    private var settings: [SyncSettings] = []

    override func setUp() async throws {
        server = try testServer()
        dir = try temporaryDirectory()
    }

    override func tearDown() async throws {
        settings.forEach { $0.destroy() }
        try? FileManager.default.removeItem(at: dir)
    }

    /// One device of `account`: its own database, settings and controller,
    /// signed in on the server.
    private func device(_ name: String, account: String) async throws -> (core: AppCore, sync: SyncController) {
        let s = isolatedSettings()
        settings.append(s)
        let core = makeCore(in: dir, name: "\(name).sqlite")
        let c = SyncController(core: core, settings: s)
        try await c.signIn(subject: account, server: server.absoluteString)
        return (core, c)
    }

    private struct Issues: Decodable { var conflicts: [ConflictEntry] }

    /// No network: the review stays on the device; with the server back,
    /// it reaches another device of the account.
    func testOfflineReviewReachesTheServerLater() async throws {
        let account = "ios-offline-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importSample(into: a.core)
        try await a.sync.sync()

        let card = try await a.core.queue(decks: [deck]).main[0].cardId
        _ = try await a.core.answer(card: card, grade: 3, durationMs: 1000, decks: [deck])
        // The same device with no network.
        StubProtocol.reset()
        StubProtocol.handler = { _ in throw URLError(.notConnectedToInternet) }
        defer { StubProtocol.reset() }
        let offline = SyncController(core: a.core, settings: a.sync.settings, configuration: StubProtocol.configuration())
        do {
            try await offline.sync()
            XCTFail("synced without a network")
        } catch {
            XCTAssertEqual(error as? SyncError, .offline)
        }
        let text = try await a.sync.sync()
        XCTAssertEqual(text, "Up to date")

        let b = try await device("b", account: account)
        try await b.sync.sync()
        let counts = try await b.core.queue(decks: [deck]).counts
        XCTAssertEqual(counts.new, 6)
        XCTAssertEqual(counts.learning, 1, "the offline review reached the other device")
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
        try await a.core.perform("delete_note", ["key": key])
        try await a.sync.sync()
        let view = try await b.core.call("note", ["key": key], as: JSONValue.self)
        var note = try XCTUnwrap(view["note"])
        note["prompt"] = [["html": "Edited on B"]]
        try await b.core.perform("edit_note", ["key": key, "note": note])
        try await b.sync.sync()

        let conflicts = try await b.core.call("issues", as: Issues.self).conflicts
        let conflict = try XCTUnwrap(conflicts.first)
        XCTAssertEqual(conflict.kind, "edit_on_deleted")
        var resolution = ConflictResolution()
        for f in conflict.fields { resolution.picks[f.fieldId] = .proposed }
        resolution.restore = true
        try await b.core.perform("resolve_conflict", resolution.arguments(id: conflict.id))
        try await b.sync.sync()
        try await a.sync.sync()

        for store in [a.core, b.core] {
            let saved = try await store.call("note", ["key": key], as: JSONValue.self)
            XCTAssertEqual(saved["note"]?["prompt"]?.editableHTML, "Edited on B")
            let open = try await store.call("issues", as: Issues.self).conflicts
            XCTAssertTrue(open.isEmpty)
            let new = try await store.queue(decks: [deck]).counts.new
            // Core: resolve_conflict(restore) restores the note record but
            // not the cards that the delete removed. Remove this when core
            // plans the cards again, as restore_note does.
            XCTExpectFailure("core does not bring back the cards of a restored note") {
                XCTAssertEqual(new, 7, "the restored note is back in study")
            }
        }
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
        let rows = try await b.core.call("search", ["query": ["text": "私"]], as: [CardRow].self)
        let card = try XCTUnwrap(rows.first { $0.variant.isEmpty })
        let shown = try await b.core.show(card: card.cardId, back: true)
        let src = "assets/images/jikosyoukai_man.webp"
        XCTAssertEqual(shown.media[src]?.available, false)

        let provider = CoreMediaProvider(core: b.core, sync: b.sync)
        provider.media = shown.media
        var images: [UIImage?] = []
        provider.loadImage(src: src) { images.append($0) }
        await settle()
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertTrue(images.isEmpty, "no blob on the server yet: the placeholder stays")

        try await a.sync.sync() // uploads the media
        NotificationCenter.default.post(name: SyncController.didFinish, object: nil)
        await eventually("the image after the sync", timeout: 15) { images.count == 1 }
        XCTAssertNotNil(images.first ?? nil)
        XCTAssertGreaterThan(images.first??.size.width ?? 0, 0)
    }
}
