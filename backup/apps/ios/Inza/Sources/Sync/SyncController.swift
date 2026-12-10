// Sync with the Inza server: the core does the protocol and encoding
// (SYNC §8, §12); the app gives it HTTP (HTTPTransport.swift) and the JWT
// (Auth.swift), and decides when to sync and when to use the live socket
// (LiveSocket.swift).

import UIKit

enum SyncError: LocalizedError, Equatable {
    case notSignedIn
    case offline
    case signInRefused
    case updateRequired
    /// This device holds the data of another account (the label).
    case otherAccount(String)
    /// The server was reached, but its answer failed (the sentence).
    case failed(String)

    var errorDescription: String? {
        switch self {
        case .notSignedIn: "Sign in to sync."
        case .offline: "Offline. Changes stay on this device and sync when the server can be reached."
        case .signInRefused: "The server refused the sign-in. Sign in again in Settings."
        case .updateRequired: "Update Inza to sync. Changes stay on this device until then."
        case let .otherAccount(label):
            "This device holds the decks of \(label). Sync never mixes two accounts."
        case let .failed(sentence): "Failed: \(sentence)"
        }
    }
}

/// The steps of a sync, on the core (fakes in tests).
struct SyncEngine: Sendable {
    var events: @Sendable (URLSessionTransport) async throws -> SyncSummary
    /// `MediaSyncOptions` JSON in, `MediaSyncReport` JSON out.
    var media: @Sendable (URLSessionTransport, String) async throws -> String
    /// The next sync request as one live message.
    var liveRequest: @Sendable () async throws -> Data = { throw SyncError.offline }
    /// Applies one live message: `done`, or what makes a POST necessary.
    var liveMessage: @Sendable (Data) async throws -> String = { _ in "again" }

    /// On the core's transfer connection (`AppCore.transfers`), so a
    /// slow server never holds up the screens' store calls.
    static func core(_ main: AppCore) -> SyncEngine {
        let core = main.transfers
        return SyncEngine(
            events: { t in try await core.run { try $0.sync(http: t) } },
            media: { t, options in try await core.run { try $0.syncMedia(http: t, optionsJson: options) } },
            liveRequest: { try await core.run { try $0.liveRequest() } },
            liveMessage: { bytes in try await core.run { try $0.liveMessage(bytes: bytes) } })
    }
}

/// When and how often the app syncs (SYNC §8.7, §8.8, §9.7): at start and
/// on return to the foreground, 2 seconds after a local change, when the
/// network comes back, and every 5 minutes while the app is open and has
/// no live socket. A failed sync retries with exponential backoff and full
/// jitter (1 s base, 5 minute cap), never sooner than the server's
/// `Retry-After`. One sync runs at a time; a request during a sync runs one
/// more after it.
///
/// The live channel (§8.7): after a sync that reaches the head, the app
/// opens a WebSocket. While it is open, each sync is one socket message,
/// and the server's pushes apply at once. Anything the socket cannot
/// finish (no reply in 15 s, a snapshot, a new device ID, a repair, a
/// backoff, more rounds than 3) falls back to `POST /v1/sync`. A socket
/// that closes opens again after a backoff and a POST; on 4001 or an
/// expired token, at once with a new token. A ping every 25 s that gets no
/// pong in 10 s closes a half-open socket. In the background the socket
/// closes.
@MainActor
final class SyncController {
    static let shared: SyncController = {
        let c = SyncController(core: .shared, settings: .standard, configuration: launchConfiguration)
        c.openSocket = { url, token in URLSessionLiveSocket(url: url, token: token, configuration: launchConfiguration) }
        return c
    }()

    /// Debug and UI tests: `-simulateOffline YES` fails every request as
    /// if there were no network.
    private nonisolated static var launchConfiguration: URLSessionConfiguration {
        let c = URLSessionConfiguration.ephemeral
        if UserDefaults.standard.bool(forKey: "simulateOffline") { c.protocolClasses = [NoNetwork.self] }
        return c
    }

    nonisolated static let debounce: TimeInterval = 2
    nonisolated static let period: TimeInterval = 300
    nonisolated static let backoffBase: TimeInterval = 1
    nonisolated static let backoffCap: TimeInterval = 300
    /// Socket rounds in a row that do not finish before a POST takes over.
    nonisolated static let maxLiveRounds = 3

    let core: AppCore
    let settings: SyncSettings
    let auth: Auth
    private let configuration: URLSessionConfiguration
    var engine: SyncEngine
    /// Waits (`Task.sleep`; a manual clock in tests). Throws when cancelled.
    var sleep: @Sendable (TimeInterval) async throws -> Void = { try await Task.sleep(for: .seconds($0)) }
    var random: (ClosedRange<Double>) -> Double = { Double.random(in: $0) }
    /// A live request without a reply in this time falls back to POST.
    var liveReplyTimeout: TimeInterval = 15
    /// The live heartbeat: a ping this often, and the wait for its pong.
    var pingInterval: TimeInterval = 25
    var pongTimeout: TimeInterval = 10
    var browser: BrowserSignIn = SystemBrowserSignIn()
    /// The OAuth client ID of this build (`InzaOAuthClientID` in Info.plist).
    var clientID: String? = (Bundle.main.object(forInfoDictionaryKey: "InzaOAuthClientID") as? String).flatMap { $0.isEmpty ? nil : $0 }

    private(set) var isSyncing = false
    /// Failed syncs in a row.
    private(set) var failures = 0
    /// The wait before the scheduled retry, while one is scheduled.
    private(set) var retryWait: TimeInterval?
    static let didFinish = Notification.Name("InzaSyncDidFinish")

    private var again = false
    private var soon: Task<Void, Never>?
    private var retry: Task<Void, Never>?
    private var periodic: Task<Void, Never>?
    private var observer: NSObjectProtocol?

    /// Opens live sockets; nil: no live channel (tests that do not test it).
    var openSocket: LiveSocketFactory?
    /// False in the background: no socket.
    var liveAllowed = true
    /// The socket, from the time it is made until it closes.
    private var socket: LiveSocket?
    /// True after the socket opened.
    private(set) var isLive = false
    private var socketFailures = 0
    private var reopen: Task<Void, Never>?
    private var heartbeat: Task<Void, Never>?
    private var liveRounds = 0
    /// The core asked for a POST (a snapshot, a repair, a new device ID).
    private var needsPost = false
    private var mediaRunning = false

    init(core: AppCore, settings: SyncSettings, configuration: URLSessionConfiguration = .ephemeral, engine: SyncEngine? = nil) {
        self.core = core
        self.settings = settings
        self.configuration = configuration
        auth = Auth(session: URLSession(configuration: configuration))
        self.engine = engine ?? .core(core)
        _ = NetworkStatus.shared
        observer = NotificationCenter.default.addObserver(forName: NetworkStatus.didConnect, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.syncSoon(after: 0) }
        }
    }

    isolated deinit {
        observer.map(NotificationCenter.default.removeObserver)
        for task in [soon, retry, periodic, reopen, heartbeat, mediaRetry] { task?.cancel() }
    }

    // MARK: Triggers

    /// Syncs every 5 minutes until `stopPeriodic` (the app is in the
    /// foreground).
    func startPeriodic() {
        periodic?.cancel()
        periodic = Task { [weak self] in
            while let sleep = self?.sleep {
                do { try await sleep(Self.period) } catch { return }
                if self?.isLive == false { self?.syncSoon(after: 0) }
            }
        }
    }

    func stopPeriodic() {
        periodic?.cancel()
        periodic = nil
    }

    /// Syncs `after` seconds from now (2 by default, the debounce after a
    /// local change). A later call moves the time. Does nothing when signed
    /// out.
    func syncSoon(after delay: TimeInterval = SyncController.debounce) {
        guard settings.isSignedIn else { return }
        soon?.cancel()
        soon = Task { [weak self] in
            if delay > 0 {
                guard let sleep = self?.sleep else { return }
                do { try await sleep(delay) } catch { return }
            }
            guard !Task.isCancelled else { return }
            self?.launch()
        }
    }

    /// Begins a background task, so iOS lets the app run after it leaves
    /// the foreground; returns the function that ends it. `expired` runs
    /// when iOS ends the time first. (A fake in tests: a simulator never
    /// suspends an app, so only a test can tell that the task holds.)
    var beginBackgroundTask: @MainActor (_ expired: @escaping @MainActor @Sendable () -> Void) -> @MainActor () -> Void = { expired in
        let app = UIApplication.shared
        let id = app.beginBackgroundTask(withName: "sync") { MainActor.assumeIsolated { expired() } }
        return { app.endBackgroundTask(id) }
    }
    private var endBackgroundTask: (@MainActor () -> Void)?

    /// SYNC §8.7: when the app leaves the foreground, the changes still
    /// waiting go at once. A background task keeps the app running until
    /// no sync runs: the one in flight, then one more (changes made during
    /// it). A plain `sync()` returns at once while one runs, which would
    /// end the task in the middle of that sync.
    func syncInBackground() {
        guard settings.isSignedIn, endBackgroundTask == nil else { return }
        endBackgroundTask = beginBackgroundTask { [weak self] in self?.backgroundTaskDone() }
        Task {
            while isSyncing { try? await Task.sleep(for: .milliseconds(100)) }
            _ = try? await sync()
            while isSyncing { try? await Task.sleep(for: .milliseconds(100)) }
            backgroundTaskDone()
        }
    }

    /// Ends the background task, once.
    private func backgroundTaskDone() {
        endBackgroundTask?()
        endBackgroundTask = nil
    }

    /// Starts a sync in its own task, so cancelling a timer never cancels
    /// a sync that runs.
    private func launch() {
        Task { _ = try? await self.sync() }
    }

    /// SYNC §9.7: a random wait up to 1 s × 2^(failures − 1), at most 5
    /// minutes (full jitter), and never sooner than `Retry-After`.
    nonisolated static func backoff(failures: Int, retryAfter: TimeInterval?, random: (ClosedRange<Double>) -> Double) -> TimeInterval {
        let exponent = Double(min(max(failures, 1) - 1, 20))
        let ceiling = min(backoffCap, backoffBase * pow(2, exponent))
        return max(random(0...ceiling), retryAfter ?? 0)
    }

    private func scheduleRetry(retryAfter: TimeInterval?) {
        let wait = Self.backoff(failures: failures, retryAfter: retryAfter, random: random)
        retry?.cancel()
        retryWait = wait
        retry = Task { [weak self] in
            guard let sleep = self?.sleep else { return }
            do { try await sleep(wait) } catch { return }
            self?.launch()
        }
    }

    // MARK: Sign-in

    /// Signs in on `server`: a development server with `account`, any other
    /// in the browser (PKCE). Nothing is saved yet: see `complete`.
    func authenticate(server text: String, account name: String?) async throws -> SignIn {
        let server = try Auth.serverURL(text)
        let a = try await auth.discover(server: server)
        let credential: Credential
        let method: SignInMethod
        switch a.method {
        case let .dev(endpoint):
            let subject = (name ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            guard !subject.isEmpty else { throw SignInError.needsAccountName }
            credential = try await auth.devToken(endpoint, subject: subject)
            method = .dev
        case .oauth:
            guard let clientID, let request = Auth.authorization(a, clientID: clientID) else { throw SignInError.noClientID(a.issuer) }
            let callback = try await browser.open(request.url, callbackScheme: Auth.redirectScheme)
            let code = try Auth.code(from: callback, for: request)
            credential = try await auth.exchange(code: code, for: request)
            method = .oauth
        }
        let account = try await auth.account(server: server, token: credential.accessToken)
        return SignIn(server: server, account: account, method: method, credential: credential)
    }

    /// The label of the account whose data this device holds, when it is
    /// not the account of `s`.
    func otherAccount(than s: SignIn) -> String? {
        guard let bound = settings.boundAccount, bound != s.key else { return nil }
        return SyncSettings.label(bound)
    }

    /// Saves the sign-in. When the device holds another account's data,
    /// `replacingLocalData` empties the database first; else it throws.
    func complete(_ s: SignIn, replacingLocalData: Bool = false) async throws {
        if let other = otherAccount(than: s) {
            guard replacingLocalData else { throw SyncError.otherAccount(other) }
            try await core.reset()
            settings.forgetDevice()
            NotificationCenter.default.post(name: AppCore.didChange, object: nil)
        }
        settings.serverURL = s.server.absoluteString
        settings.account = s.account
        settings.method = s.method
        settings.credential = s.credential
        failures = 0
    }

    /// Development sign-in (launch arguments, tests).
    func signIn(subject: String, server: String) async throws {
        try await complete(try await authenticate(server: server, account: subject))
    }

    /// A valid access token: the stored one, else a renewed one (the dev
    /// issuer, or the refresh token). `renew` skips the stored one (the
    /// server refused it).
    private func validToken(server: URL, renew: Bool) async throws -> String {
        if !renew, let c = settings.credential, c.expires > Date().addingTimeInterval(60) { return c.accessToken }
        let fresh: Credential
        switch settings.method {
        case .oauth:
            guard let c = settings.credential else { throw SignInError.expired }
            fresh = try await auth.refresh(c)
        case .dev:
            guard let subject = settings.account else { throw SyncError.notSignedIn }
            fresh = try await auth.devToken(server.appendingPathComponent("dev-issuer/token"), subject: subject)
        }
        settings.credential = fresh
        return fresh.accessToken
    }

    /// The core's HTTP stack with a valid token, or nil when signed out
    /// or the token cannot be renewed now.
    func transport() async -> URLSessionTransport? {
        guard settings.isSignedIn, let server = try? Auth.serverURL(settings.serverURL),
              let token = try? await validToken(server: server, renew: false) else { return nil }
        return URLSessionTransport(base: server, token: token, configuration: configuration)
    }

    // MARK: Sync

    /// Syncs now: events, then media (uploads, and the prefetch of cards
    /// due soon on an unmetered network). Returns a short summary. During
    /// another sync it returns at once and that sync runs once more.
    @discardableResult
    func sync() async throws -> String {
        guard settings.isSignedIn else { throw SyncError.notSignedIn }
        guard !isSyncing else {
            again = true
            return "Syncing…"
        }
        isSyncing = true
        retry?.cancel()
        retry = nil
        retryWait = nil
        defer {
            isSyncing = false
            NotificationCenter.default.post(name: Self.didFinish, object: nil)
            if again {
                again = false
                launch()
            }
        }
        if let socket, isLive, !needsPost, let text = await overSocket(socket) { return text }
        needsPost = false
        var transport: URLSessionTransport?
        do {
            let server = try Auth.serverURL(settings.serverURL)
            let key = SyncSettings.key(server: server.absoluteString, account: settings.account ?? "")
            if let bound = settings.boundAccount, bound != key { throw SyncError.otherAccount(SyncSettings.label(bound)) }

            // One more try with a renewed token when the server refuses it.
            var summary: SyncSummary?
            for renew in [false, true] where summary == nil {
                let t = URLSessionTransport(base: server, token: try await validToken(server: server, renew: renew), configuration: configuration)
                transport = t
                do {
                    summary = try await engine.events(t)
                } catch where t.lastReply?.status == 401 {
                    if renew { throw SyncError.signInRefused }
                }
            }
            guard let summary, let transport else { throw SyncError.signInRefused }
            settings.boundAccount = key

            var text = summary.done ? "Up to date" : "Partly synced"
            if summary.unacked > 0 { text += " · \(summary.unacked) waiting" }
            if summary.blocked { text = "Update Inza to apply new changes" }
            if summary.backoff { text += " · retrying later" }
            settings.lastSync = Date()
            settings.lastResult = text
            if summary.backoff {
                failures += 1
                scheduleRetry(retryAfter: nil)
            } else {
                failures = 0
            }
            NotificationCenter.default.post(name: AppCore.didChange, object: nil)

            // Media after events, so the server counts the references.
            await syncMedia(transport)
            if summary.done, !summary.blocked { openLive(server: server) }
            return text
        } catch {
            let failure = Self.failure(error, reply: transport?.lastReply)
            settings.lastResult = failure.error.map { describe($0) }
                ?? (transport?.lastReply?.status == 429 ? "The server is busy · retrying later" : "Failed: \(describe(error))")
            if failure.retry {
                failures += 1
                scheduleRetry(retryAfter: failure.retryAfter)
            }
            throw failure.error ?? error
        }
    }

    /// Media after events (uploads, and the prefetch of cards due soon on
    /// an unmetered network); the result goes to `lastMedia`. A transfer
    /// that failed runs again after a backoff: with a live socket open no
    /// poll would retry it.
    private func syncMedia(_ transport: URLSessionTransport) async {
        if mediaPaused { return }
        defer { mediaReplied(transport.lastReply) }
        let options = NetworkStatus.shared.isUnmetered ? #"{"download":"due_soon"}"# : #"{"download":"none"}"#
        var failed = true
        do {
            let json = try await engine.media(transport, options)
            let report = try AppCore.decode(MediaSyncReport.self, json)
            settings.lastMedia = report.summary
            failed = !report.uploadFailed.isEmpty || !report.downloadFailed.isEmpty
        } catch {
            let status = transport.lastReply?.status ?? 0
            let reason = switch status {
            // The sentence, without its period.
            case _ where transport.lastReply?.tooLarge != nil: String(transport.lastReply?.tooLarge?.dropLast() ?? "")
            case 0: "the server cannot be reached"
            case 500...: "the server failed (HTTP \(status))"
            default: describe(error)
            }
            settings.lastMedia = "Media failed: \(reason). Retried at the next sync."
        }
        mediaRetry?.cancel()
        mediaRetry = nil
        mediaRetryWait = nil
        guard failed else {
            mediaFailures = 0
            return
        }
        mediaFailures += 1
        let wait = Self.backoff(failures: mediaFailures, retryAfter: transport.lastReply?.retryAfter, random: random)
        let sleep = self.sleep
        mediaRetryWait = wait
        mediaRetry = Task { [weak self] in
            do { try await sleep(wait) } catch { return }
            self?.mediaRetryWait = nil
            self?.syncSoon(after: 0)
        }
    }

    /// After a 429 on a media route, no media request goes out until its
    /// Retry-After is over (§9.7; the media routes take the account rate).
    private(set) var mediaPausedUntil: Date?
    var mediaPaused: Bool { (mediaPausedUntil ?? .distantPast) > Date() }

    /// Notes the server's answer to a media request.
    func mediaReplied(_ reply: URLSessionTransport.Reply?) {
        guard reply?.status == 429 else { return }
        mediaPausedUntil = Date().addingTimeInterval(reply?.retryAfter ?? Self.backoffBase)
    }

    private var mediaFailures = 0
    private var mediaRetry: Task<Void, Never>?
    /// The wait before the media retry, while one is scheduled.
    private(set) var mediaRetryWait: TimeInterval?

    // MARK: Live channel

    /// The app goes to the background: close the socket.
    func enterBackground() {
        liveAllowed = false
        closeLive()
    }

    /// The app is open again: the next sync that reaches the head opens
    /// the socket.
    func enterForeground() {
        liveAllowed = true
    }

    /// Closes the socket and stops the reopen timer (background, sign-out).
    func closeLive() {
        reopen?.cancel()
        reopen = nil
        socket?.close()
    }

    private func openLive(server: URL) {
        guard let openSocket, liveAllowed, socket == nil, reopen == nil, settings.isSignedIn,
              let token = settings.credential?.accessToken, let url = liveURL(server) else { return }
        let s = openSocket(url, token)
        socket = s
        s.onOpen = { [weak self, weak s] in
            guard let self, let s, self.socket === s else { return }
            self.isLive = true
            self.startHeartbeat(s)
            // The first request registers the socket; then the server pushes.
            self.syncSoon(after: 0)
        }
        s.onMessage = { [weak self, weak s] data in
            guard let self, let s, self.socket === s else { return }
            self.received(data)
        }
        s.onClose = { [weak self, weak s] code in
            guard let self, let s else { return }
            self.closed(s, code: code)
        }
    }

    /// One sync round over the socket. Nil when the round needs a POST:
    /// the socket closed or did not answer, the answer needs more than the
    /// socket can do, or several rounds did not finish.
    private func overSocket(_ socket: LiveSocket) async -> String? {
        guard let bytes = try? await engine.liveRequest(), self.socket === socket, isLive else { return nil }
        let waiting = Pending<String>()
        pending = waiting
        let next = await waiting.wait(timeout: liveReplyTimeout, sleep: sleep, timedOut: "timeout") {
            socket.send(bytes)
        }
        if pending === waiting { pending = nil }
        switch next {
        case "done":
            failures = 0
            liveRounds = 0
            settings.lastSync = Date()
            settings.lastResult = "Up to date"
            NotificationCenter.default.post(name: AppCore.didChange, object: nil)
            if let t = await transport() { await syncMedia(t) }
            return "Up to date"
        case "again" where liveRounds + 1 < Self.maxLiveRounds:
            // More to send or to pull: another round on the socket.
            liveRounds += 1
            NotificationCenter.default.post(name: AppCore.didChange, object: nil)
            again = true
            return "Partly synced"
        case "timeout":
            socket.close()
        default:
            break
        }
        liveRounds = 0
        return nil
    }

    /// The reply in flight, if any.
    private var pending: Pending<String>?
    /// Live messages apply in the order they came.
    private var inbox: Task<Void, Never>?

    private func received(_ data: Data) {
        socketFailures = 0
        let waiting = pending
        let isReply = waiting != nil && isLiveReply(data) != false
        let previous = inbox
        inbox = Task { [engine] in
            await previous?.value
            let next = (try? await engine.liveMessage(data)) ?? "error"
            if isReply, let waiting, pending === waiting { return waiting.resolve(next) }
            // A push (or a reply nobody waits for any more). `again`: one
            // more round, on the socket; anything else needs a POST.
            if next == "done" { return pushApplied() }
            if next != "again" { needsPost = true }
            syncSoon(after: 0)
        }
    }

    /// The server pushed events and the core applied them.
    private func pushApplied() {
        settings.lastSync = Date()
        settings.lastResult = "Up to date"
        NotificationCenter.default.post(name: AppCore.didChange, object: nil)
        NotificationCenter.default.post(name: Self.didFinish, object: nil)
        guard !mediaRunning, !isSyncing else { return }
        mediaRunning = true
        Task {
            if let t = await transport() { await syncMedia(t) }
            mediaRunning = false
        }
    }

    private func closed(_ s: LiveSocket, code: Int) {
        guard socket === s else { return }
        socket = nil
        isLive = false
        heartbeat?.cancel()
        heartbeat = nil
        pending?.resolve("closed")
        guard liveAllowed, settings.isSignedIn else { return }
        let expired = code == 4001 || (settings.credential?.expires ?? .distantPast) < Date().addingTimeInterval(60)
        // A socket that closes again before any message takes the backoff
        // even with an expired token: with tokens that expire at once
        // (the issuer's `expires_in`), every close looked expired, and the
        // app renewed tokens and opened sockets in a loop.
        socketFailures += 1
        if expired, socketFailures == 1 {
            // §8.1: open again at once with a new token.
            reopen = Task { [weak self] in
                guard let self, let server = try? Auth.serverURL(settings.serverURL),
                      (try? await validToken(server: server, renew: true)) != nil, !Task.isCancelled else { return }
                reopen = nil
                openLive(server: server)
            }
        } else {
            // A POST after the backoff; when it reaches the head, the
            // socket opens again.
            let wait = Self.backoff(failures: socketFailures, retryAfter: nil, random: random)
            let sleep = self.sleep
            reopen = Task { [weak self] in
                do { try await sleep(wait) } catch { return }
                self?.reopen = nil
                self?.syncSoon(after: 0)
            }
        }
    }

    /// Pings the socket; a missing pong closes it (half-open connection).
    private func startHeartbeat(_ s: LiveSocket) {
        heartbeat?.cancel()
        let sleep = self.sleep, interval = pingInterval, timeout = pongTimeout
        heartbeat = Task { [weak self, weak s] in
            while true {
                do { try await sleep(interval) } catch { return }
                guard let s, self?.socket === s else { return }
                let pong = await Pending<Bool>().wait(timeout: timeout, sleep: sleep, timedOut: false) { done in
                    s.ping { done($0) }
                }
                guard !Task.isCancelled else { return }
                if !pong { return s.close() }
            }
        }
    }

    /// What a failed sync means: the error to show, and whether and when
    /// to try again. A refused sign-in, an old app, and another account's
    /// data do not get better by themselves; the rest retries.
    private static func failure(_ error: Error, reply: URLSessionTransport.Reply?) -> (error: Error?, retry: Bool, retryAfter: TimeInterval?) {
        switch error {
        case SyncError.signInRefused, SignInError.expired, SyncError.otherAccount, SyncError.notSignedIn, SignInError.badServerURL:
            return (error, false, nil)
        case SignInError.unreachable, SignInError.insecureServer:
            return (SyncError.offline, true, nil)
        default: break
        }
        if let sentence = reply?.tooLarge { return (SyncError.failed(sentence), true, nil) }
        switch reply?.status {
        case 0: return (SyncError.offline, true, nil)
        case 426: return (SyncError.updateRequired, false, nil)
        case 429: return (nil, true, reply?.retryAfter)
        default: return (nil, true, nil)
        }
    }
}

/// A value that comes from a callback, or `timedOut` after a wait.
@MainActor
final class Pending<T: Sendable> {
    private var continuation: CheckedContinuation<T, Never>?
    private var value: T?
    private var timer: Task<Void, Never>?

    /// Runs `start`, then waits for `resolve` (or the callback that
    /// `start` gets) at most `timeout` seconds.
    func wait(timeout: TimeInterval, sleep: @escaping @Sendable (TimeInterval) async throws -> Void, timedOut: T,
              _ start: (@escaping @MainActor (T) -> Void) -> Void) async -> T {
        timer = Task { [weak self] in
            do { try await sleep(timeout) } catch { return }
            self?.resolve(timedOut)
        }
        start { [weak self] in self?.resolve($0) }
        if let value { return value }
        return await withCheckedContinuation { continuation = $0 }
    }

    func wait(timeout: TimeInterval, sleep: @escaping @Sendable (TimeInterval) async throws -> Void, timedOut: T,
              _ start: () -> Void) async -> T {
        await wait(timeout: timeout, sleep: sleep, timedOut: timedOut) { (_: @escaping @MainActor (T) -> Void) in start() }
    }

    /// The first value wins.
    func resolve(_ v: T) {
        guard value == nil else { return }
        value = v
        timer?.cancel()
        timer = nil
        continuation?.resume(returning: v)
        continuation = nil
    }
}
