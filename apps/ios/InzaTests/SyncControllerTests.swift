// When the app syncs and what it does after a failure (SYNC §8.7, §8.8,
// §9.6, §9.7): the debounce, one sync at a time, the retry backoff, the
// server's Retry-After, a refused token, an old app, no network, and one
// account per device. The clock is manual; the core's sync is a fake,
// except where a test sends real HTTP to a stub.

import XCTest
@testable import Inza

/// A fake core sync: counts calls, runs `behavior`.
@MainActor
final class FakeEngine {
    private(set) var calls = 0
    /// Each call's `Task.isCancelled` at its end.
    private(set) var cancelledAtEnd: [Bool] = []
    var behavior: (URLSessionTransport) async throws -> SyncSummary = { _ in doneSummary() }
    /// Live messages the core got, and its answer to each.
    private(set) var liveMessages: [Data] = []
    var liveAnswer: (Data) -> String = { _ in "done" }
    private(set) var liveRequests = 0

    var engine: SyncEngine {
        SyncEngine(
            events: { t in try await self.run(t) },
            media: { _, _ in emptyMediaReport },
            liveRequest: { await self.nextLiveRequest() },
            liveMessage: { await self.apply($0) })
    }

    private func nextLiveRequest() -> Data {
        liveRequests += 1
        return Data([0xA1, 0x01, UInt8(liveRequests)])
    }

    private func apply(_ data: Data) -> String {
        liveMessages.append(data)
        return liveAnswer(data)
    }

    private func run(_ t: URLSessionTransport) async throws -> SyncSummary {
        calls += 1
        defer { cancelledAtEnd.append(Task.isCancelled) }
        return try await behavior(t)
    }
}

/// Holds a sync open until the test opens it.
@MainActor
final class Gate {
    private var waiting: [CheckedContinuation<Void, Never>] = []
    private var isOpen = false
    private(set) var waiters = 0

    func wait() async {
        if isOpen { return }
        waiters += 1
        await withCheckedContinuation { waiting.append($0) }
    }

    func open() {
        isOpen = true
        waiting.forEach { $0.resume() }
        waiting = []
    }
}

struct NoReply: Error {}

@MainActor
final class SyncControllerTests: XCTestCase {
    private var dir: URL!
    private var settings: SyncSettings!
    private var clock: ManualClock!
    private var fake: FakeEngine!
    private var controller: SyncController!

    override func setUp() async throws {
        dir = try temporaryDirectory()
        settings = isolatedSettings()
        settings.signInForTest(server: "http://localhost:18499", account: "me")
        clock = ManualClock()
        fake = FakeEngine()
        controller = make(configuration: .ephemeral, engine: fake.engine)
        StubProtocol.reset()
    }

    override func tearDown() async throws {
        controller = nil
        settings.destroy()
        StubProtocol.reset()
        try? FileManager.default.removeItem(at: dir)
    }

    private func make(configuration: URLSessionConfiguration, engine: SyncEngine?) -> SyncController {
        let c = SyncController(core: makeCore(in: dir), settings: settings, configuration: configuration, engine: engine)
        let clock = clock!
        c.sleep = { try await clock.sleep($0) }
        c.random = { $0.upperBound }
        return c
    }

    // MARK: Triggers

    /// Three local changes in a row give one sync, 2 s after the last one.
    func testLocalChangesDebounceIntoOneSync() async {
        controller.syncSoon()
        controller.syncSoon()
        controller.syncSoon()
        await settle()
        XCTAssertEqual(clock.pending, [SyncController.debounce], "a later change moves the time; earlier waits end")
        XCTAssertEqual(fake.calls, 0)
        clock.fire()
        await eventually("one sync") { fake.calls == 1 }
        await settle()
        XCTAssertEqual(fake.calls, 1)
    }

    /// A sync asked for while one runs runs once more after it, however
    /// many times it was asked.
    func testRequestsDuringASyncRunOneMoreSync() async throws {
        let gate = Gate()
        fake.behavior = { _ in await gate.wait(); return doneSummary() }
        let first = Task { try await controller.sync() }
        await eventually("the first sync runs") { gate.waiters == 1 }
        let second = try await controller.sync()
        let third = try await controller.sync()
        XCTAssertEqual([second, third], ["Syncing…", "Syncing…"])
        gate.open()
        _ = try await first.value
        await eventually("one more sync") { fake.calls == 2 }
        await settle()
        XCTAssertEqual(fake.calls, 2)
    }

    /// A local change during a sync moves the debounce timer; it must not
    /// cancel the sync that runs (a cancelled sync drops its token request
    /// and media step).
    func testNewChangeDoesNotCancelTheRunningSync() async {
        let gate = Gate()
        fake.behavior = { _ in await gate.wait(); return doneSummary() }
        controller.syncSoon(after: 0)
        await eventually("the sync runs") { gate.waiters == 1 }
        controller.syncSoon()
        await settle()
        gate.open()
        await eventually("the sync ends") { fake.cancelledAtEnd.count == 1 }
        XCTAssertEqual(fake.cancelledAtEnd, [false])
    }

    /// SYNC §8.7: leaving the foreground during a sync. The background
    /// task begins at once and ends only after that sync and one more
    /// (for changes made during it) have finished.
    func testBackgroundTaskHoldsUntilNoSyncRuns() async throws {
        var log: [String] = []
        controller.beginBackgroundTask = { [fake] _ in
            log.append("begin after \(fake!.calls) syncs")
            return { log.append("end after \(fake!.calls) syncs") }
        }
        let gate = Gate()
        fake.behavior = { _ in await gate.wait(); return doneSummary() }
        let inFlight = Task { try await controller.sync() }
        await eventually("a sync runs") { gate.waiters == 1 }
        controller.syncInBackground()
        XCTAssertEqual(log, ["begin after 1 syncs"])
        await settle()
        XCTAssertEqual(log.count, 1, "the task holds while the sync runs")
        gate.open()
        _ = try await inFlight.value
        await eventually("the task ends", timeout: 10) { log.count == 2 }
        XCTAssertEqual(log, ["begin after 1 syncs", "end after 2 syncs"])
    }

    /// When iOS ends the background time first, the task ends then, and
    /// not a second time when the sync finishes.
    func testExpiredBackgroundTaskEndsOnce() async throws {
        var ends = 0
        var expire: (@MainActor @Sendable () -> Void)?
        controller.beginBackgroundTask = { expired in
            expire = expired
            return { ends += 1 }
        }
        let gate = Gate()
        fake.behavior = { _ in await gate.wait(); return doneSummary() }
        controller.syncInBackground()
        await eventually("the sync runs") { gate.waiters == 1 }
        expire?()
        XCTAssertEqual(ends, 1)
        gate.open()
        await eventually("the sync ends") { fake.cancelledAtEnd.count == 1 }
        await settle()
        XCTAssertEqual(ends, 1)
    }

    func testNetworkReturnSyncsAtOnce() async {
        NotificationCenter.default.post(name: NetworkStatus.didConnect, object: nil)
        await eventually("a sync") { fake.calls == 1 }
    }

    func testEveryFiveMinutesWhileOpen() async {
        controller.startPeriodic()
        await settle()
        XCTAssertEqual(clock.pending, [300])
        clock.fire(300)
        await eventually("a sync") { fake.calls == 1 }
        await eventually("the next wait") { clock.pending == [300] }
        controller.stopPeriodic()
        await settle()
        XCTAssertEqual(clock.pending, [])
    }

    func testSignedOutNeverSyncs() async {
        settings.signOut()
        controller.syncSoon(after: 0)
        NotificationCenter.default.post(name: NetworkStatus.didConnect, object: nil)
        await settle()
        XCTAssertEqual(fake.calls, 0)
        do {
            try await controller.sync()
            XCTFail("synced while signed out")
        } catch {
            XCTAssertEqual(error as? SyncError, .notSignedIn)
        }
    }

    // MARK: Backoff

    /// SYNC §9.7: full jitter with a 1 s base and a 5 minute cap.
    func testBackoffFormula() {
        let top: (ClosedRange<Double>) -> Double = { $0.upperBound }
        let bottom: (ClosedRange<Double>) -> Double = { $0.lowerBound }
        XCTAssertEqual(SyncController.backoff(failures: 1, retryAfter: nil, random: top), 1, "the first retry waits at most the base")
        XCTAssertEqual(SyncController.backoff(failures: 2, retryAfter: nil, random: top), 2)
        XCTAssertEqual(SyncController.backoff(failures: 9, retryAfter: nil, random: top), 256)
        XCTAssertEqual(SyncController.backoff(failures: 10, retryAfter: nil, random: top), 300)
        XCTAssertEqual(SyncController.backoff(failures: 5000, retryAfter: nil, random: top), 300)
        XCTAssertEqual(SyncController.backoff(failures: 3, retryAfter: nil, random: bottom), 0, "full jitter starts at 0")
        XCTAssertEqual(SyncController.backoff(failures: 1, retryAfter: 120, random: top), 120, "never before Retry-After")
        XCTAssertEqual(SyncController.backoff(failures: 10, retryAfter: 30, random: top), 300)
    }

    /// A server or proxy sends any Retry-After it likes. Only whole seconds
    /// (RFC 9110 §10.2.3) count, and a huge number saturates: a negative,
    /// fractional or infinite value crashed the transport (the conversion
    /// to milliseconds trapped).
    func testRetryAfterOfAnySizeReadsWithoutACrash() {
        let cases: [(String, UInt64?)] = [
            ("2", 2000), ("0", 0), (" 7 ", 7000), ("99999999999999999999", UInt64.max), ("18446744073709551", 18_446_744_073_709_551_000), ("18446744073709552", UInt64.max),
            ("-1", nil), ("inf", nil), ("nan", nil), ("1e30", nil), ("1.5", nil), ("Wed, 21 Oct 2015 07:28:00 GMT", nil),
        ]
        defer { StubProtocol.reset() }
        for (header, expected) in cases {
            StubProtocol.handler = { _ in StubProtocol.Response(status: 429, headers: ["Retry-After": header], body: Data()) }
            let t = URLSessionTransport(base: URL(string: "http://busy.invalid")!, token: "t", configuration: StubProtocol.configuration())
            let reply = t.request(method: "POST", path: "/v1/sync", contentType: nil, range: nil, body: Data())
            XCTAssertEqual(reply.status, 429, header)
            XCTAssertEqual(reply.retryAfterMs, expected, header)
            XCTAssertEqual(t.lastReply?.retryAfter, expected.map { TimeInterval($0) / 1000 }, header)
        }
    }

    /// The media routes take the account rate (server round 10): 429 with
    /// Retry-After. A card fetches each image it shows that is not on this
    /// device; after a 429 no image fetch goes out until Retry-After is
    /// over (as on web), else each card sent more requests that the server
    /// refused. The image waits and loads after a later sync.
    func testImageFetchesWaitForRetryAfter() async throws {
        let c = make(configuration: StubProtocol.configuration(), engine: fake.engine)
        StubProtocol.handler = { _ in StubProtocol.Response(status: 429, headers: ["Retry-After": "30"], body: Data()) }
        let provider = CoreMediaProvider(core: c.core, sync: c)
        let hash = { (c: Character) in String(repeating: c, count: 64) }
        provider.media = ["a.png": MediaInfo(sha256: hash("a"), available: false), "b.png": MediaInfo(sha256: hash("b"), available: false)]
        provider.loadImage(src: "a.png") { _ in }
        await eventually("the first image waits") { provider.waiting["a.png"]?.count == 1 }
        let sent = StubProtocol.requests.count
        XCTAssertGreaterThan(sent, 0)
        provider.loadImage(src: "b.png") { _ in }
        await eventually("the second image waits") { provider.waiting["b.png"]?.count == 1 }
        XCTAssertEqual(StubProtocol.requests.count, sent, "no request inside Retry-After")
        XCTAssertEqual(c.mediaPausedUntil?.timeIntervalSinceNow ?? 0, 30, accuracy: 5)
    }

    /// Failures retry by themselves with a growing wait; a success stops
    /// the retries and starts the count again.
    func testFailuresRetryWithGrowingWaitsUntilASuccess() async throws {
        var fail = true
        fake.behavior = { _ in if fail { throw NoReply() }; return doneSummary() }
        do { try await controller.sync() } catch {}
        var waits: [TimeInterval] = []
        for _ in 0..<10 {
            guard let wait = controller.retryWait else { return XCTFail("no retry after a failure") }
            waits.append(wait)
            let calls = fake.calls
            await eventually("the retry waits") { clock.pending == [wait] }
            clock.fire(wait)
            await eventually("the retry runs") { fake.calls == calls + 1 }
            await eventually("the retry ends") { !controller.isSyncing }
        }
        XCTAssertEqual(waits, [1, 2, 4, 8, 16, 32, 64, 128, 256, 300])
        fail = false
        let wait = try XCTUnwrap(controller.retryWait)
        clock.fire(wait)
        await eventually("the last retry succeeds") { controller.failures == 0 }
        await settle()
        XCTAssertNil(controller.retryWait)
        XCTAssertEqual(clock.pending, [])
    }

    // MARK: Server answers (real HTTP to a stub, through the core)

    /// A stubbed sync endpoint and dev issuer; the fake engine sends one
    /// request through the transport, like the core does.
    private func stubbed(_ sync: @escaping (URLRequest) throws -> StubProtocol.Response) -> SyncController {
        StubProtocol.handler = { request in
            if request.url?.path == "/dev-issuer/token" { return .json(["access_token": "fresh", "expires_in": 3600]) }
            return try sync(request)
        }
        fake.behavior = { t in
            let reply = await Task.detached {
                t.request(method: "POST", path: "/v1/sync", contentType: "application/vnd.inza.sync+cbor", range: nil, body: Data())
            }.value
            guard reply.status == 200 else { throw InzaError.Failed(kind: "sync", message: "sync: http status \(reply.status)", json: "{}") }
            return doneSummary()
        }
        return make(configuration: StubProtocol.configuration(), engine: fake.engine)
    }

    /// 401: the token is renewed once and the sync goes on.
    func testRefusedTokenIsRenewedOnce() async throws {
        let c = stubbed { $0.bearer == "fresh" ? StubProtocol.Response() : StubProtocol.Response(status: 401) }
        let text = try await c.sync()
        XCTAssertEqual(text, "Up to date")
        XCTAssertEqual(settings.credential?.accessToken, "fresh")
        XCTAssertEqual(StubProtocol.requests.map { $0.url?.path ?? "" }, ["/v1/sync", "/dev-issuer/token", "/v1/sync"])
    }

    /// A token refused twice needs a new sign-in: no retry loop.
    func testTokenRefusedAgainAsksForSignIn() async throws {
        let c = stubbed { _ in StubProtocol.Response(status: 401) }
        do {
            try await c.sync()
            XCTFail("synced with a refused token")
        } catch {
            XCTAssertEqual(error as? SyncError, .signInRefused)
        }
        XCTAssertNil(c.retryWait)
        XCTAssertEqual(settings.lastResult, SyncError.signInRefused.errorDescription)
    }

    /// 426 (SYNC §9.6): ask for an update and keep the changes; no retry.
    func testOldAppIsAskedToUpdate() async throws {
        let c = stubbed { _ in StubProtocol.Response(status: 426) }
        do {
            try await c.sync()
            XCTFail("synced on 426")
        } catch {
            XCTAssertEqual(error as? SyncError, .updateRequired)
        }
        XCTAssertNil(c.retryWait)
    }

    /// 429 with Retry-After: the retry waits at least that long.
    func testBusyServerRetryAfterIsHonored() async throws {
        let c = stubbed { _ in StubProtocol.Response(status: 429, headers: ["Retry-After": "120"]) }
        do { try await c.sync() } catch {}
        XCTAssertEqual(c.retryWait, 120)
        XCTAssertEqual(settings.lastResult, "The server is busy · retrying later")
    }

    // MARK: Answer size limits (SYNC §8.6, §10)

    /// A sync or API answer is read up to 16 MiB. A larger one, sent or
    /// declared, is an error with a sentence, and the read stops at the
    /// limit (a hostile server could send an endless body). The server
    /// was reached: its status is kept. Real HTTP on this machine: the
    /// server gets out at most the limit and what the sockets buffer.
    func testServerAnswerOver16MiBStopsTheRead() throws {
        for declared in [false, true] {
            let server = try EndlessServer(total: 256 << 20, declared: declared)
            let t = URLSessionTransport(base: server.url, token: "t")
            let reply = t.request(method: "POST", path: "/v1/sync", contentType: nil, range: nil, body: Data([1]))
            XCTAssertEqual(reply.error, "The server sent an answer larger than 16 MiB. Inza stopped reading it.", "declared: \(declared)")
            XCTAssertEqual(t.lastReply?.status, 200)
            XCTAssertLessThan(server.sent(), declared ? 16 << 20 : 32 << 20, "declared: \(declared)")
        }
        // The limit itself is read.
        let server = try EndlessServer(total: 16 << 20, declared: false)
        let reply = URLSessionTransport(base: server.url, token: "t")
            .request(method: "POST", path: "/v1/sync", contentType: nil, range: nil, body: Data([1]))
        XCTAssertNil(reply.error)
        XCTAssertEqual(reply.body.count, 16 << 20)
    }

    /// A media file from the object store is read up to 100 MiB.
    func testMediaAnswerOver100MiBStopsTheRead() throws {
        let server = try EndlessServer(total: 512 << 20, declared: false)
        let t = URLSessionTransport(base: URL(string: "http://unused.invalid")!, token: "t")
        let reply = t.request(method: "GET", path: server.url.absoluteString + "/blobs/x?sig=1", contentType: nil, range: nil, body: Data())
        XCTAssertEqual(reply.error, "The media store sent an answer larger than 100 MiB. Inza stopped reading it.")
        XCTAssertLessThan(server.sent(), 116 << 20)
    }

    /// Through the real core: an answer over the limit is a failed sync
    /// with the sentence, not "offline", and it retries.
    func testOversizedAnswerFailsTheSyncNotOffline() async throws {
        StubProtocol.handler = { _ in .large(64 << 20, declared: false) }
        let c = SyncController(core: makeCore(in: dir), settings: settings, configuration: StubProtocol.configuration())
        let clock = clock!
        c.sleep = { try await clock.sleep($0) }
        c.random = { $0.upperBound }
        let sentence = "The server sent an answer larger than 16 MiB. Inza stopped reading it."
        do {
            try await c.sync()
            XCTFail("synced with an oversized answer")
        } catch {
            XCTAssertNotEqual(error as? SyncError, .offline)
            XCTAssertEqual(error.localizedDescription, "Failed: \(sentence)")
        }
        XCTAssertEqual(settings.lastResult, "Failed: \(sentence)")
        XCTAssertEqual(c.retryWait, 1)
    }

    // MARK: Offline (the real core)

    /// No network: the sync fails as offline and retries; the review stays
    /// in the outbox and study goes on.
    func testOfflineKeepsTheReviewAndRetries() async throws {
        let core = makeCore(in: dir)
        let deck = try await importSample(into: core)
        let card = try await core.queue(decks: [deck]).main[0].cardId
        _ = try await core.answer(card: card, grade: 3, durationMs: 1000, decks: [deck])
        StubProtocol.handler = { _ in throw URLError(.notConnectedToInternet) }
        let c = SyncController(core: core, settings: settings, configuration: StubProtocol.configuration())
        let clock = clock!
        c.sleep = { try await clock.sleep($0) }
        c.random = { $0.upperBound }
        do {
            try await c.sync()
            XCTFail("synced offline")
        } catch {
            XCTAssertEqual(error as? SyncError, .offline)
        }
        XCTAssertEqual(settings.lastResult, SyncError.offline.errorDescription)
        XCTAssertEqual(c.retryWait, 1)
        XCTAssertFalse(StubProtocol.requests.isEmpty, "the core tried the server")
        let counts = try await core.queue(decks: [deck]).counts
        XCTAssertEqual(counts.new, 6)
        XCTAssertEqual(counts.learning, 1, "the review is still on the device")
    }

    // MARK: One account per device

    /// A database that synced with one account never syncs with another.
    func testDatabaseOfAnotherAccountDoesNotSync() async throws {
        settings.boundAccount = SyncSettings.key(server: "http://localhost:18499", account: "anna")
        do {
            try await controller.sync()
            XCTFail("synced another account's data")
        } catch {
            XCTAssertEqual(error as? SyncError, .otherAccount("anna on localhost:18499"))
        }
        XCTAssertEqual(fake.calls, 0)
        XCTAssertNil(controller.retryWait)
    }

    /// The first successful sync binds the database to the account.
    func testFirstSyncBindsTheDatabase() async throws {
        XCTAssertNil(settings.boundAccount)
        try await controller.sync()
        XCTAssertEqual(settings.boundAccount, SyncSettings.key(server: "http://localhost:18499", account: "me"))
    }

    /// Signing in as another account asks first; replacing empties the
    /// database and forgets the old account.
    func testSignInAsAnotherAccountReplacesLocalData() async throws {
        let core = makeCore(in: dir)
        _ = try await importSample(into: core)
        let c = SyncController(core: core, settings: settings)
        settings.boundAccount = SyncSettings.key(server: "http://localhost:18499", account: "me")
        let other = SignIn(server: URL(string: "http://localhost:18499")!, account: "anna", method: .dev,
                           credential: Credential(accessToken: "a", expires: .distantFuture))
        XCTAssertEqual(c.otherAccount(than: other), "me on localhost:18499")
        do {
            try await c.complete(other)
            XCTFail("signed in over another account's data")
        } catch {
            XCTAssertEqual(error as? SyncError, .otherAccount("me on localhost:18499"))
        }
        XCTAssertEqual(settings.account, "me", "nothing changed")
        let before = try await core.decks()
        XCTAssertEqual(before.count, 1)

        try await c.complete(other, replacingLocalData: true)
        XCTAssertEqual(settings.account, "anna")
        XCTAssertNil(settings.boundAccount)
        let after = try await core.decks()
        XCTAssertEqual(after.count, 0, "the old account's decks left the device")
    }

    /// The same account signs in again with no question.
    func testSameAccountSignsInAgain() {
        settings.boundAccount = SyncSettings.key(server: "http://localhost:18499", account: "me")
        let same = SignIn(server: URL(string: "http://localhost:18499")!, account: "me", method: .dev,
                          credential: Credential(accessToken: "a", expires: .distantFuture))
        XCTAssertNil(controller.otherAccount(than: same))
    }
}
