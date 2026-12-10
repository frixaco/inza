// The live channel (SYNC §8.7) in the sync controller, with a fake socket
// and a fake core: the socket opens after a sync that reaches the head,
// carries the next syncs, applies pushes, falls back to POST, opens again
// with backoff (at once with a new token on 4001), closes when half-open
// or in the background, and pauses the 5-minute poll. The server tests are
// in ServerSyncTests and FaultTests.

import XCTest
@testable import Inza

/// A socket the test drives.
@MainActor
final class FakeSocket: LiveSocket {
    var onOpen: (() -> Void)?
    var onMessage: ((Data) -> Void)?
    var onClose: ((Int) -> Void)?
    let url: URL
    let token: String
    private(set) var sent: [Data] = []
    private(set) var pings: [(Bool) -> Void] = []
    private(set) var isClosed = false

    init(url: URL, token: String) {
        self.url = url
        self.token = token
    }

    func send(_ data: Data) { sent.append(data) }
    func ping(_ pong: @escaping @MainActor (Bool) -> Void) { pings.append(pong) }
    func close() { serverClose(0) }

    func open() { onOpen?() }
    func deliver(_ data: Data) { onMessage?(data) }
    func serverClose(_ code: Int) {
        guard !isClosed else { return }
        isClosed = true
        onClose?(code)
    }
}

/// CBOR `{0: 0}`: a reply. `{0: h''}`: a push.
let liveReplyBytes = Data([0xA1, 0x00, 0x00])
let livePushBytes = Data([0xA1, 0x00, 0x40])

@MainActor
final class LiveChannelTests: XCTestCase {
    private var dir: URL!
    private var settings: SyncSettings!
    private var clock: ManualClock!
    private var fake: FakeEngine!
    private var controller: SyncController!
    private var sockets: [FakeSocket] = []

    override func setUp() async throws {
        dir = try temporaryDirectory()
        settings = isolatedSettings()
        settings.signInForTest(server: "http://localhost:18499", account: "me")
        clock = ManualClock()
        fake = FakeEngine()
        sockets = []
        StubProtocol.reset()
        StubProtocol.handler = { request in
            guard request.url?.path == "/dev-issuer/token" else { throw URLError(.cannotConnectToHost) }
            return .json(["access_token": "fresh", "expires_in": 3600])
        }
        let c = SyncController(core: makeCore(in: dir), settings: settings, configuration: StubProtocol.configuration(), engine: fake.engine)
        let clock = clock!
        c.sleep = { try await clock.sleep($0) }
        c.random = { $0.upperBound }
        c.openSocket = { [unowned self] url, token in
            let s = FakeSocket(url: url, token: token)
            sockets.append(s)
            return s
        }
        controller = c
    }

    override func tearDown() async throws {
        controller.closeLive()
        controller = nil
        settings.destroy()
        StubProtocol.reset()
        try? FileManager.default.removeItem(at: dir)
    }

    /// A sync over POST, the socket opens, and its first round (which
    /// registers it on the server) is answered.
    private func openLive() async throws -> FakeSocket {
        try await controller.sync()
        let socket = try XCTUnwrap(sockets.last)
        socket.open()
        await eventually("the first live request") { socket.sent.count == 1 }
        socket.deliver(liveReplyBytes)
        await eventually("the first round ends") { !controller.isSyncing }
        XCTAssertTrue(controller.isLive)
        return socket
    }

    func testSocketOpensAfterASyncAndCarriesTheNextSync() async throws {
        let socket = try await openLive()
        XCTAssertEqual(socket.url.absoluteString, "ws://localhost:18499/v1/sync/live")
        XCTAssertEqual(socket.token, "test-token")
        XCTAssertEqual(fake.calls, 1, "only the first sync was a POST")

        let sync = Task { try await controller.sync() }
        await eventually("the request goes on the socket") { socket.sent.count == 2 }
        socket.deliver(liveReplyBytes)
        let text = try await sync.value
        XCTAssertEqual(text, "Up to date")
        XCTAssertEqual(fake.calls, 1)
        XCTAssertEqual(fake.liveMessages.count, 2)
    }

    /// A push the core applies changes the screens; no POST.
    func testPushAppliesWithoutAPost() async throws {
        let socket = try await openLive()
        let changed = expectation(forNotification: AppCore.didChange, object: nil)
        socket.deliver(livePushBytes)
        await fulfillment(of: [changed], timeout: 2)
        await settle()
        XCTAssertEqual(fake.calls, 1)
    }

    /// A push that does not follow the device cursor: one more round,
    /// on the socket.
    func testPushThatDoesNotFollowRunsAnotherRound() async throws {
        let socket = try await openLive()
        fake.liveAnswer = { _ in "again" }
        socket.deliver(livePushBytes)
        await eventually("a socket round") { socket.sent.count == 2 }
        XCTAssertEqual(fake.calls, 1)
    }

    /// A push the socket cannot finish (a new device ID): a POST.
    func testPushThatNeedsMoreRunsAPost() async throws {
        let socket = try await openLive()
        fake.liveAnswer = { _ in "reidentify" }
        socket.deliver(livePushBytes)
        await eventually("a POST") { fake.calls == 2 }
        XCTAssertEqual(socket.sent.count, 1)
    }

    /// An answer the socket cannot finish (a snapshot) goes to POST in the
    /// same sync.
    func testSnapshotAnswerFallsBackToPost() async throws {
        let socket = try await openLive()
        fake.liveAnswer = { _ in "snapshot" }
        let sync = Task { try await controller.sync() }
        await eventually("the request goes on the socket") { socket.sent.count == 2 }
        socket.deliver(liveReplyBytes)
        _ = try await sync.value
        XCTAssertEqual(fake.calls, 2)
    }

    /// No reply in 15 s: the socket closes and the sync goes on over POST.
    func testNoReplyFallsBackToPost() async throws {
        let socket = try await openLive()
        let sync = Task { try await controller.sync() }
        await eventually("the request goes on the socket") { socket.sent.count == 2 }
        await eventually("the reply timer") { clock.pending.contains(controller.liveReplyTimeout) }
        clock.fire(controller.liveReplyTimeout)
        let text = try await sync.value
        XCTAssertEqual(text, "Up to date")
        XCTAssertTrue(socket.isClosed)
        XCTAssertEqual(fake.calls, 2)
    }

    /// A closed socket: a POST after the backoff, then a new socket.
    func testClosedSocketOpensAgainAfterBackoffAndAPost() async throws {
        let socket = try await openLive()
        socket.serverClose(1006)
        XCTAssertFalse(controller.isLive)
        await eventually("the backoff") { clock.pending.contains(1) }
        XCTAssertEqual(sockets.count, 1)
        clock.fire(1)
        await eventually("a POST") { fake.calls == 2 }
        await eventually("a new socket") { sockets.count == 2 }
    }

    /// The token expired (4001): a new token and a new socket at once.
    func testExpiredTokenOpensAgainAtOnceWithANewToken() async throws {
        let socket = try await openLive()
        socket.serverClose(4001)
        await eventually("a new socket") { sockets.count == 2 }
        XCTAssertEqual(sockets.last?.token, "fresh")
        XCTAssertEqual(fake.calls, 1, "no POST needed")
        XCTAssertEqual(StubProtocol.requests.map { $0.url?.path ?? "" }, ["/dev-issuer/token"])
    }

    /// The issuer gives tokens that expire at once (`expires_in: 0`), and
    /// the server drops each new socket before it opens. A new token and
    /// a new socket come at once only the first time; then the backoff
    /// applies. Before, each close counted as an expired token, and the
    /// app opened sockets and renewed tokens in a loop with no wait.
    func testSocketThatKeepsFailingWithShortTokensBacksOff() async throws {
        StubProtocol.handler = { request in
            guard request.url?.path == "/dev-issuer/token" else { throw URLError(.cannotConnectToHost) }
            return .json(["access_token": "fresh", "expires_in": 0])
        }
        let socket = try await openLive()
        settings.credential = Credential(accessToken: "short", expires: Date())
        socket.serverClose(1011)
        await eventually("a new socket at once") { sockets.count == 2 }
        sockets[1].serverClose(1006)
        await eventually("the backoff") { clock.pending.contains(2) }
        await settle()
        XCTAssertEqual(sockets.count, 2, "no third socket before the backoff")
        clock.fire(2)
        await eventually("a POST after the backoff") { fake.calls == 2 }
    }

    /// A ping with no pong in 10 s closes a half-open socket.
    func testHalfOpenSocketCloses() async throws {
        let socket = try await openLive()
        await eventually("the ping timer") { clock.pending.contains(controller.pingInterval) }
        clock.fire(controller.pingInterval)
        await eventually("a ping") { socket.pings.count == 1 }
        socket.pings[0](true)
        await eventually("the next ping timer") { clock.pending.contains(controller.pingInterval) }
        XCTAssertFalse(socket.isClosed, "a pong keeps the socket")
        clock.fire(controller.pingInterval)
        await eventually("a second ping") { socket.pings.count == 2 }
        clock.fire(controller.pongTimeout)
        await eventually("the socket closes") { socket.isClosed }
        XCTAssertFalse(controller.isLive)
    }

    /// SYNC §8.8: no 5-minute poll while the socket is open.
    func testNoPollWhileLive() async throws {
        _ = try await openLive()
        controller.startPeriodic()
        await eventually("the poll timer") { clock.pending.contains(SyncController.period) }
        clock.fire(SyncController.period)
        await settle()
        XCTAssertEqual(fake.calls, 1)
        XCTAssertEqual(fake.liveRequests, 1)
        controller.stopPeriodic()
    }

    /// In the background the socket closes and does not open again until
    /// the app is open.
    func testBackgroundClosesTheSocket() async throws {
        let socket = try await openLive()
        controller.enterBackground()
        XCTAssertTrue(socket.isClosed)
        try await controller.sync()
        XCTAssertEqual(sockets.count, 1, "no socket in the background")
        XCTAssertFalse(clock.pending.contains(1), "no reopen timer")
        controller.enterForeground()
        try await controller.sync()
        XCTAssertEqual(sockets.count, 2)
    }

    func testReplyOrPush() {
        XCTAssertEqual(isLiveReply(liveReplyBytes), true)
        XCTAssertEqual(isLiveReply(livePushBytes), false)
        XCTAssertEqual(isLiveReply(Data([0xB8, 0x18, 0x00, 0x01])), true, "a map of 24 entries")
        XCTAssertEqual(isLiveReply(Data([0xBF, 0x00, 0x58, 0x10])), false, "an indefinite map with bytes")
        XCTAssertNil(isLiveReply(Data([0x28, 0xB5, 0x2F, 0xFD, 0x00])), "zstd")
        XCTAssertNil(isLiveReply(Data()))
    }
}
