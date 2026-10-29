// Network and server faults against the real dev server, through the fault
// proxy of scripts/test-ios.sh (fault-proxy.py): the connection drops in
// the middle of a sync request, of its reply, of a media upload and of a
// download; the server restarts; it answers 429, 503 or 426; the live
// socket closes or goes half-open. After each fault the next sync must
// finish with no event lost and none stored twice (SYNC §1, §8.5).
// Skipped without the proxy.

import CryptoKit
import UIKit
import XCTest
@testable import Inza

@MainActor
final class FaultTests: XCTestCase {
    private var dir: URL!
    private var proxy: FaultProxy!
    private var direct: URL!
    private var devices: [TestDevice] = []

    override func setUp() async throws {
        direct = try testServer()
        proxy = try FaultProxy.fromEnvironment()
        try await proxy.reset()
        dir = try temporaryDirectory()
    }

    override func tearDown() async throws {
        devices.forEach { $0.destroy() }
        devices = []
        try? await proxy?.reset()
        if let dir { try? FileManager.default.removeItem(at: dir) }
    }

    /// A device whose server traffic goes through the proxy.
    private func device(_ name: String, account: String, live: Bool = false, proxied: Bool = true) async throws -> TestDevice {
        let d = try await TestDevice(dir: dir, name: name, account: account, server: proxied ? proxy.server : direct, live: live)
        devices.append(d)
        return d
    }

    private func cards(_ d: TestDevice, _ deck: String) async throws -> Int {
        try await d.core.stats(decks: [deck], days: 1).totalCards
    }

    /// A deck big enough that one sync request is several hundred KB.
    private func bigDeck(_ count: Int = 3000) throws -> URL {
        try writeDeck(in: dir, id: "faults/big", title: "Faults", count: count)
    }

    private func syncExpectingFailure(_ d: TestDevice, _ what: String) async -> Error? {
        do {
            try await d.sync.sync()
            XCTFail("\(what): the sync did not fail")
            return nil
        } catch {
            return error
        }
    }

    // MARK: Drops in the middle of a sync

    /// The connection drops while the request uploads: nothing is stored;
    /// the next sync sends the same events.
    func testDropDuringTheRequest() async throws {
        let account = "ios-fault-up-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importDeck(at: try bigDeck(), into: a.core)
        try await proxy.rule("cut", match: "POST /v1/sync ", ["dir": "up", "after": "30000"])
        let error = await syncExpectingFailure(a, "cut upload")
        XCTAssertEqual(error as? SyncError, .offline)
        XCTAssertNotNil(a.sync.retryWait, "a retry is scheduled")
        let text = try await a.sync.sync()
        XCTAssertEqual(text, "Up to date")

        let b = try await device("b", account: account, proxied: false)
        try await b.sync.sync()
        let n = try await cards(b, deck)
        XCTAssertEqual(n, 3000)
    }

    /// The connection drops while the reply comes back: the server stored
    /// the events, the device does not know. The retry gets the original
    /// results; nothing is stored twice.
    func testDropDuringTheReply() async throws {
        let account = "ios-fault-down-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importDeck(at: try bigDeck(), into: a.core)
        try await proxy.rule("cut", match: "POST /v1/sync ", ["dir": "down", "after": "100"])
        _ = await syncExpectingFailure(a, "cut reply")
        let text = try await a.sync.sync()
        XCTAssertEqual(text, "Up to date", "no waiting events: the retry acked them all")

        let b = try await device("b", account: account, proxied: false)
        try await b.sync.sync()
        let n = try await cards(b, deck)
        XCTAssertEqual(n, 3000)
        // A third device pulls the log again: still one copy of each note.
        let c = try await device("c", account: account, proxied: false)
        try await c.sync.sync()
        let rows = try await c.core.call("deck_notes", ["id": deck], as: [JSONValue].self)
        XCTAssertEqual(rows.count, 3000)
    }

    /// A new device pulls a large account and the reply drops halfway:
    /// the next sync goes on from its cursor.
    func testDropDuringALargePull() async throws {
        let account = "ios-fault-pull-\(UUID().uuidString)"
        let a = try await device("a", account: account, proxied: false)
        let deck = try await importDeck(at: try bigDeck(), into: a.core)
        try await a.sync.sync()
        let b = try await device("b", account: account)
        try await proxy.rule("cut", match: "POST /v1/sync ", ["dir": "down", "after": "200000"])
        _ = await syncExpectingFailure(b, "cut pull")
        try await b.sync.sync()
        let n = try await cards(b, deck)
        XCTAssertEqual(n, 3000)
    }

    // MARK: Media

    /// A 1 MB image of noise (PNG does not compress it).
    private func noiseImage() -> Data {
        let size = 512
        var bytes = [UInt8](repeating: 0, count: size * size * 4)
        var x: UInt32 = 2463534242
        for i in bytes.indices {
            x ^= x << 13; x ^= x >> 17; x ^= x << 5
            bytes[i] = i % 4 == 3 ? 255 : UInt8(truncatingIfNeeded: x)
        }
        let provider = CGDataProvider(data: Data(bytes) as CFData)!
        let image = CGImage(width: size, height: size, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: size * 4,
                            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                            provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)!
        return UIImage(cgImage: image).pngData()!
    }

    private func mediaDeck(_ image: Data) throws -> URL {
        try writeDeck(in: dir, id: "faults/media", title: "Media faults", count: 1, assets: ["images/noise.png": image]) { _ in
            """
              - id: picture
                type: prompt_response
                prompt:
                  - html: What is this?
                    media:
                      - {kind: image, src: assets/images/noise.png, alt: Noise}
                answer: Noise

            """
        }
    }

    private func sha256(_ data: Data) -> String {
        SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    }

    /// The upload of a blob drops halfway. The core tries each transfer 3
    /// times, so one drop costs nothing; 3 drops fail the media step, the
    /// next sync uploads it, and another device gets the same bytes.
    func testDropDuringAMediaUpload() async throws {
        let image = noiseImage()
        XCTAssertGreaterThan(image.count, 500_000)
        let account = "ios-fault-upload-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        try await importDeck(at: try mediaDeck(image), into: a.core)
        try await proxy.rule("cut", route: "s3", match: "PUT ", count: 3, ["dir": "up", "after": "200000"])
        try await a.sync.sync()
        XCTAssertEqual(a.settings.lastMedia, "Media: 1 failed, retried at the next sync")
        XCTAssertNotNil(a.sync.mediaRetryWait, "a media retry is scheduled")
        await eventually("the retry uploads the blob", timeout: 10) { a.settings.lastMedia == "Media: 1 uploaded" }

        let b = try await device("b", account: account, proxied: false)
        try await b.sync.sync()
        let t = await b.sync.transport()
        let transport = try XCTUnwrap(t)
        let hash = sha256(image)
        let bytes = try await b.core.run { try $0.fetchMedia(http: transport, sha256: hash) }
        XCTAssertEqual(bytes, image)
    }

    /// The download of a blob drops halfway (3 times, so the core's own
    /// retries fail too): no partial blob is kept, and the next try gets
    /// the whole file.
    func testDropDuringAMediaDownload() async throws {
        let image = noiseImage()
        let hash = sha256(image)
        let account = "ios-fault-download-\(UUID().uuidString)"
        let a = try await device("a", account: account, proxied: false)
        try await importDeck(at: try mediaDeck(image), into: a.core)
        try await a.sync.sync()
        XCTAssertEqual(a.settings.lastMedia, "Media: 1 uploaded")

        let b = try await device("b", account: account)
        let t = await b.sync.transport()
        let transport = try XCTUnwrap(t)
        _ = try await b.core.run { try $0.sync(http: transport) }
        try await proxy.rule("cut", route: "s3", match: "GET ", count: 3, ["dir": "down", "after": "100000"])
        let first = try? await b.core.run { try $0.fetchMedia(http: transport, sha256: hash) }
        XCTAssertNil(first ?? nil, "a cut download gives no bytes")
        let local = try await b.core.run { try $0.getMedia(sha256: hash) }
        XCTAssertNil(local, "no partial blob is stored")
        let second = try await b.core.run { try $0.fetchMedia(http: transport, sha256: hash) }
        XCTAssertEqual(second, image)
    }

    /// The server fails the media commit: the next sync commits.
    func testMediaCommitFails() async throws {
        let account = "ios-fault-commit-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        try await importDeck(at: try mediaDeck(noiseImage()), into: a.core)
        try await proxy.rule("status", match: "POST /v1/media/commit", ["status": "500"])
        try await a.sync.sync()
        XCTAssertEqual(a.settings.lastMedia, "Media failed: the server failed (HTTP 500). Retried at the next sync.")
        XCTAssertNotNil(a.sync.mediaRetryWait, "a media retry is scheduled")
        await eventually("the retry commits the blob", timeout: 10) { a.settings.lastMedia == "Media: 1 uploaded" }
    }

    // MARK: Server answers

    /// 429 with Retry-After: the retry waits at least that long; the
    /// next sync goes through.
    func testBusyServer() async throws {
        let a = try await device("a", account: "ios-fault-429-\(UUID().uuidString)")
        _ = try await importSample(into: a.core)
        try await proxy.rule("status", match: "POST /v1/sync ", ["status": "429", "retry_after": "7"])
        _ = await syncExpectingFailure(a, "429")
        XCTAssertEqual(a.settings.lastResult, "The server is busy · retrying later")
        XCTAssertGreaterThanOrEqual(a.sync.retryWait ?? 0, 7)
        let text = try await a.sync.sync()
        XCTAssertEqual(text, "Up to date")
    }

    /// 503 three times: each failure retries; the changes wait on the
    /// device and arrive after.
    func testServerErrors() async throws {
        let account = "ios-fault-503-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importSample(into: a.core)
        try await proxy.rule("status", match: "POST /v1/sync ", count: 3, ["status": "503"])
        for i in 1...3 {
            _ = await syncExpectingFailure(a, "503 #\(i)")
            XCTAssertEqual(a.sync.failures, i)
            XCTAssertNotNil(a.sync.retryWait)
        }
        try await a.sync.sync()
        XCTAssertEqual(a.sync.failures, 0)
        let b = try await device("b", account: account, proxied: false)
        try await b.sync.sync()
        let n = try await cards(b, deck)
        XCTAssertEqual(n, 7)
    }

    /// 426: ask for an update, keep the changes, no retry loop.
    func testOldApp() async throws {
        let account = "ios-fault-426-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importSample(into: a.core)
        try await proxy.rule("status", match: "POST /v1/sync ", ["status": "426"])
        let error = await syncExpectingFailure(a, "426")
        XCTAssertEqual(error as? SyncError, .updateRequired)
        XCTAssertNil(a.sync.retryWait)
        XCTAssertEqual(a.settings.lastResult, SyncError.updateRequired.errorDescription)
        // After the update: the changes are still there and sync.
        try await a.sync.sync()
        let b = try await device("b", account: account, proxied: false)
        try await b.sync.sync()
        let n = try await cards(b, deck)
        XCTAssertEqual(n, 7)
    }

    // MARK: Server restart

    /// The server restarts while devices sync: syncs that fail retry by
    /// themselves, the live socket opens again, and pushes go on.
    func testServerRestart() async throws {
        let account = "ios-fault-restart-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importSample(into: a.core)
        try await a.sync.sync()
        let b = try await device("b", account: account, live: true)
        try await b.sync.sync()
        await eventually("B is live", timeout: 10) { b.sync.isLive && !b.sync.isSyncing }

        let restart = Task { _ = try await proxy.post("restart") }
        try await Task.sleep(for: .milliseconds(300))
        let card = try await a.core.queue(decks: [deck]).main[0].cardId
        _ = try await a.core.answer(card: card, grade: 1, durationMs: 1000, decks: [deck])
        _ = try? await a.sync.sync() // during the restart: fails and retries, or goes through
        let started = Date()
        _ = try await restart.value
        recordNumber("server restart", Date().timeIntervalSince(started) + 0.3, "s")
        await eventually("A's change reaches the server", timeout: 60) { a.settings.lastResult == "Up to date" && !a.sync.isSyncing }
        await eventually("B's socket opens again", timeout: 60) { b.sync.isLive }
        let reconnect = try await eventuallyAsync("B has A's review", timeout: 30) {
            try await b.core.queue(decks: [deck]).counts.learning == 1
        }
        XCTAssertNotNil(reconnect)
        // And a new change still arrives through a push.
        let next = try await a.core.queue(decks: [deck]).main[0].cardId
        _ = try await a.core.answer(card: next, grade: 1, durationMs: 1000, decks: [deck])
        try await a.sync.sync()
        try await eventuallyAsync("the next push", timeout: 5) { try await b.core.queue(decks: [deck]).counts.learning == 2 }
    }

    // MARK: Live socket

    /// The connection of the live socket drops: it opens again after the
    /// backoff, and pushes go on.
    func testLiveSocketDrops() async throws {
        let account = "ios-fault-wsdrop-\(UUID().uuidString)"
        let a = try await device("a", account: account, proxied: false)
        let deck = try await importSample(into: a.core)
        try await a.sync.sync()
        let b = try await device("b", account: account, live: true)
        try await b.sync.sync()
        await eventually("B is live", timeout: 10) { b.sync.isLive && !b.sync.isSyncing }
        try await proxy.post("drop")
        await eventually("B sees the drop", timeout: 5) { !b.sync.isLive }
        await eventually("B's socket opens again", timeout: 15) { b.sync.isLive && !b.sync.isSyncing }
        let card = try await a.core.queue(decks: [deck]).main[0].cardId
        _ = try await a.core.answer(card: card, grade: 1, durationMs: 1000, decks: [deck])
        try await a.sync.sync()
        try await eventuallyAsync("the push", timeout: 5) { try await b.core.queue(decks: [deck]).counts.learning == 1 }
    }

    /// The live connection goes half-open (nothing passes, nothing
    /// closes): the heartbeat closes it, and the app opens a new one.
    func testLiveSocketHalfOpen() async throws {
        let account = "ios-fault-halfopen-\(UUID().uuidString)"
        let a = try await device("a", account: account, proxied: false)
        let deck = try await importSample(into: a.core)
        try await a.sync.sync()
        let b = try await device("b", account: account, live: true)
        b.sync.pingInterval = 1
        b.sync.pongTimeout = 1
        try await b.sync.sync()
        await eventually("B is live", timeout: 10) { b.sync.isLive && !b.sync.isSyncing }
        try await proxy.post("hold", ["on": "1"])
        let held = Date()
        await eventually("the heartbeat closes the half-open socket", timeout: 6) { !b.sync.isLive }
        recordNumber("half-open socket detected after", Date().timeIntervalSince(held), "s")
        await eventually("a new socket", timeout: 15) { b.sync.isLive && !b.sync.isSyncing }
        let card = try await a.core.queue(decks: [deck]).main[0].cardId
        _ = try await a.core.answer(card: card, grade: 1, durationMs: 1000, decks: [deck])
        try await a.sync.sync()
        try await eventuallyAsync("the push on the new socket", timeout: 5) { try await b.core.queue(decks: [deck]).counts.learning == 1 }
    }

    /// A live request gets no reply (half-open): after the reply timeout
    /// the same sync finishes over POST.
    func testLiveRequestWithoutReplyFallsBackToPost() async throws {
        let account = "ios-fault-noreply-\(UUID().uuidString)"
        let b = try await device("b", account: account, live: true)
        let deck = try await importSample(into: b.core)
        b.sync.liveReplyTimeout = 2
        b.sync.pingInterval = 600
        try await b.sync.sync()
        await eventually("B is live", timeout: 10) { b.sync.isLive && !b.sync.isSyncing }
        try await proxy.post("hold", ["on": "1"])
        let card = try await b.core.queue(decks: [deck]).main[0].cardId
        _ = try await b.core.answer(card: card, grade: 1, durationMs: 1000, decks: [deck])
        let posts = b.posts.value
        let started = Date()
        let text = try await b.sync.sync()
        XCTAssertEqual(text, "Up to date")
        XCTAssertEqual(b.posts.value, posts + 1, "the sync went on over POST")
        XCTAssertLessThan(Date().timeIntervalSince(started), 10)
        let a = try await device("a", account: account, proxied: false)
        try await a.sync.sync()
        let learning = try await a.core.queue(decks: [deck]).counts.learning
        XCTAssertEqual(learning, 1)
    }
}
