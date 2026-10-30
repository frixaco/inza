// The live channel against the dev server from scripts/test-ios.sh
// (SYNC §8.7): two devices of one account with live sockets; a change on
// one reaches the other through a push, with no POST, in less than 2 s
// (§1 goal 4). The server closes a socket with 4001 when its token
// expires; the app opens a new one with a new token. Skipped without a
// server.

import XCTest
@testable import Inza

/// A socket that records how it closed.
@MainActor
final class ObservedSocket: LiveSocket {
    let inner: LiveSocket
    private(set) var closeCode: Int?
    var onOpen: (() -> Void)? { didSet { inner.onOpen = onOpen } }
    var onMessage: ((Data) -> Void)? { didSet { inner.onMessage = onMessage } }
    var onClose: ((Int) -> Void)?

    init(_ inner: LiveSocket) {
        self.inner = inner
        inner.onClose = { [weak self] code in
            self?.closeCode = code
            self?.onClose?(code)
        }
    }

    func send(_ data: Data) { inner.send(data) }
    func ping(_ pong: @escaping @MainActor (Bool) -> Void) { inner.ping(pong) }
    func close() { inner.close() }
}

@MainActor
final class LiveServerTests: XCTestCase {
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
        let d = try await TestDevice(dir: dir, name: name, account: account, server: server, live: true)
        devices.append(d)
        return d
    }

    private func learning(_ d: TestDevice, _ deck: String) async throws -> Int {
        try await d.core.queue(decks: [deck]).counts.learning
    }

    func testChangeReachesTheOtherDeviceThroughAPush() async throws {
        let account = "ios-live-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importSample(into: a.core)
        try await a.sync.sync()
        let b = try await device("b", account: account)
        try await b.sync.sync()
        await eventually("both sockets open and registered", timeout: 10) {
            a.sync.isLive && b.sync.isLive && !a.sync.isSyncing && !b.sync.isSyncing
        }
        let aPosts = a.posts.value, bPosts = b.posts.value

        for round in 1...3 {
            let card = try await a.core.queue(decks: [deck]).main[0].cardId
            _ = try await a.core.answer(card: card, grade: 1, durationMs: 1000, decks: [deck])
            let start = Date()
            try await a.sync.sync()
            let took = try await eventuallyAsync("B gets the review through a push", timeout: 5) {
                try await learning(b, deck) == round
            }
            let latency = Date().timeIntervalSince(start)
            recordNumber("live push latency, round \(round)", latency * 1000, "ms")
            XCTAssertNotNil(took)
            XCTAssertLessThan(latency, 2, "SYNC §1: changes reach other online devices in less than 2 s")
        }
        XCTAssertEqual(a.posts.value, aPosts, "A sent over the socket")
        XCTAssertEqual(b.posts.value, bPosts, "B never polled")
    }

    /// The server answers pings, so the heartbeat can tell a half-open
    /// socket from a quiet one.
    func testServerAnswersPings() async throws {
        let token = try await devToken(server, "ios-ping-\(UUID().uuidString)")
        let socket = URLSessionLiveSocket(url: try XCTUnwrap(liveURL(server)), token: token, configuration: .ephemeral)
        defer { socket.close() }
        let opened = expectation(description: "open")
        socket.onOpen = { opened.fulfill() }
        await fulfillment(of: [opened], timeout: 5)
        let pong = expectation(description: "pong")
        socket.ping { ok in
            XCTAssertTrue(ok)
            pong.fulfill()
        }
        await fulfillment(of: [pong], timeout: 5)
    }

    /// §8.1: the token expires, the server closes with 4001, the app opens
    /// a new socket with a new token, and pushes go on.
    func testExpiredTokenClosesWith4001AndTheSocketOpensAgain() async throws {
        let account = "ios-live-4001-\(UUID().uuidString)"
        let a = try await device("a", account: account)
        let deck = try await importSample(into: a.core)
        try await a.sync.sync()
        let b = try await device("b", account: account)
        var bSockets: [ObservedSocket] = []
        let factory = b.sync.openSocket!
        b.sync.openSocket = { url, token in
            let s = ObservedSocket(factory(url, token))
            bSockets.append(s)
            return s
        }
        b.settings.credential = Credential(accessToken: try await devToken(server, account, ttl: 4), expires: Date().addingTimeInterval(3600))
        try await b.sync.sync()
        await eventually("B's socket opens", timeout: 10) { b.sync.isLive }
        await eventually("the server closes it when the token expires", timeout: 15) { bSockets.first?.closeCode != nil }
        recordNumber("close code on token expiry", Double(bSockets.first?.closeCode ?? -1), "")
        XCTAssertEqual(bSockets.first?.closeCode, 4001)
        await eventually("a new socket with a new token", timeout: 10) { bSockets.count == 2 && b.sync.isLive && !b.sync.isSyncing }
        XCTAssertGreaterThan(b.settings.credential?.expires ?? .distantPast, Date().addingTimeInterval(600))

        let card = try await a.core.queue(decks: [deck]).main[0].cardId
        _ = try await a.core.answer(card: card, grade: 1, durationMs: 1000, decks: [deck])
        try await a.sync.sync()
        try await eventuallyAsync("the push reaches B on the new socket", timeout: 5) { try await learning(b, deck) == 1 }
    }
}
