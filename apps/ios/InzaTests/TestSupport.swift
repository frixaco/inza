// Shared helpers: a fresh account store with the sample deck, isolated
// sync settings, a manual clock, a URL stub, and the dev server from
// `scripts/test-ios.sh` (`TEST_RUNNER_INZA_SYNC_SERVER`).

import Foundation
import XCTest
@testable import Inza

/// A store in a temporary folder.
func makeCore(in dir: URL, name: String = "account.sqlite") -> AppCore {
    AppCore(url: dir.appendingPathComponent(name))
}

func temporaryDirectory() throws -> URL {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir
}

var sampleDeckURL: URL {
    get throws { try XCTUnwrap(Bundle.main.resourceURL?.appendingPathComponent("SampleDeck/kaishi")) }
}

/// Imports the bundled sample deck (`example/kaishi`, 6 notes, 7 cards).
@discardableResult
func importSample(into core: AppCore, choices: ImportChoices = ImportChoices()) async throws -> String {
    let package = try prepareImport(path: try sampleDeckURL.path)
    let json = try await core.run { [json = choices.json] in try $0.applyImport(package: package, choicesJson: json) }
    return try AppCore.decode(ImportReport.self, json).deckId
}

/// A copy of the sample deck with `line` of its notes file replaced.
func samplePackage(in dir: URL, replacing line: String, with new: String) throws -> PreparedPackage {
    let copy = dir.appendingPathComponent("kaishi-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.copyItem(at: try sampleDeckURL, to: copy)
    let notes = copy.appendingPathComponent("notes/0001-0250.yaml")
    let yaml = try String(contentsOf: notes, encoding: .utf8)
    let changed = yaml.replacingOccurrences(of: line, with: new)
    XCTAssertNotEqual(changed, yaml, "the sample deck no longer has the line")
    try changed.write(to: notes, atomically: true, encoding: .utf8)
    return try prepareImport(path: copy.path)
}

let oxygenLine = "  - {id: oxygen, type: prompt_response, prompt: \"Symbol for oxygen?\", answer: O}\n"

/// Sync settings in their own defaults suite and keychain service.
func isolatedSettings() -> SyncSettings {
    let id = "inza-test-\(UUID().uuidString)"
    return SyncSettings(defaults: UserDefaults(suiteName: id)!, keychain: Keychain(service: id))
}

extension SyncSettings {
    /// Removes every trace of these settings.
    func destroy() {
        credential = nil
        for key in defaults.dictionaryRepresentation().keys where key.hasPrefix("sync.") { defaults.removeObject(forKey: key) }
    }

    /// Signed in with the dev issuer as `account`, with a token that is
    /// valid for an hour.
    func signInForTest(server: String, account: String, token: String = "test-token") {
        serverURL = server
        self.account = account
        method = .dev
        credential = Credential(accessToken: token, expires: Date().addingTimeInterval(3600))
    }
}

/// The dev server, or a skip.
func testServer() throws -> URL {
    guard let server = ProcessInfo.processInfo.environment["INZA_SYNC_SERVER"].flatMap(URL.init(string:)) else {
        throw XCTSkip("run scripts/test-ios.sh (or set TEST_RUNNER_INZA_SYNC_SERVER) to test against a server")
    }
    return server
}

/// A dev-issuer token for `subject` on `server`.
func devToken(_ server: URL, _ subject: String) async throws -> String {
    try await Auth(session: .shared).devToken(server.appendingPathComponent("dev-issuer/token"), subject: subject).accessToken
}

/// Polls `condition` on the main actor until it holds, for up to
/// `timeout` seconds of real time.
@MainActor
func eventually(_ what: String, timeout: TimeInterval = 5, _ condition: () -> Bool) async {
    let deadline = Date().addingTimeInterval(timeout)
    while !condition() {
        if Date() > deadline { return XCTFail("timed out: \(what)") }
        try? await Task.sleep(for: .milliseconds(10))
    }
}

/// Lets queued main-actor work run (tasks that the code under test
/// started), then returns.
@MainActor
func settle() async {
    for _ in 0..<20 { await Task.yield() }
    try? await Task.sleep(for: .milliseconds(50))
}

/// A clock that only moves when the test says so: `sleep` waits until
/// `fire`. Cancelled waits end at once with `CancellationError`.
final class ManualClock: @unchecked Sendable {
    private struct Waiter {
        var id: UUID
        var seconds: TimeInterval
        var continuation: CheckedContinuation<Void, Error>
    }

    private let lock = NSLock()
    private var waiters: [Waiter] = []

    func sleep(_ seconds: TimeInterval) async throws {
        let id = UUID()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (c: CheckedContinuation<Void, Error>) in
                lock.lock()
                defer { lock.unlock() }
                if Task.isCancelled {
                    c.resume(throwing: CancellationError())
                } else {
                    waiters.append(Waiter(id: id, seconds: seconds, continuation: c))
                }
            }
        } onCancel: {
            lock.lock()
            let i = waiters.firstIndex { $0.id == id }
            let w = i.map { waiters.remove(at: $0) }
            lock.unlock()
            w?.continuation.resume(throwing: CancellationError())
        }
    }

    /// The waits that have not ended, in the order they began.
    var pending: [TimeInterval] {
        lock.lock()
        defer { lock.unlock() }
        return waiters.map(\.seconds)
    }

    /// Ends the waits of `seconds` (every wait when nil).
    func fire(_ seconds: TimeInterval? = nil) {
        lock.lock()
        let due = waiters.filter { seconds == nil || $0.seconds == seconds }
        waiters.removeAll { w in due.contains { $0.id == w.id } }
        lock.unlock()
        due.forEach { $0.continuation.resume() }
    }
}

/// A fake server: every request of a `URLSession` made with
/// `StubProtocol.configuration()` goes to `StubProtocol.handler`. A handler
/// returns a status, headers and a body, or throws a `URLError` (no reply).
final class StubProtocol: URLProtocol, @unchecked Sendable {
    struct Response {
        var status: Int = 200
        var headers: [String: String] = ["Content-Type": "application/json"]
        var body = Data()

        static func json(_ object: Any, status: Int = 200) -> Response {
            Response(status: status, body: try! JSONSerialization.data(withJSONObject: object))
        }
    }

    nonisolated(unsafe) static var handler: ((URLRequest) throws -> Response)?
    private static let lock = NSLock()
    nonisolated(unsafe) private static var log: [URLRequest] = []

    /// Every request so far, with its body in `httpBody`.
    static var requests: [URLRequest] {
        lock.lock()
        defer { lock.unlock() }
        return log
    }

    static func reset() {
        lock.lock()
        log = []
        lock.unlock()
        handler = nil
    }

    static func configuration() -> URLSessionConfiguration {
        let c = URLSessionConfiguration.ephemeral
        c.protocolClasses = [StubProtocol.self]
        return c
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        var request = self.request
        if request.httpBody == nil, let stream = request.httpBodyStream {
            request.httpBody = Self.read(stream)
        }
        Self.lock.lock()
        Self.log.append(request)
        Self.lock.unlock()
        do {
            guard let handler = Self.handler else { throw URLError(.cannotConnectToHost) }
            let r = try handler(request)
            let response = HTTPURLResponse(url: request.url!, statusCode: r.status, httpVersion: "HTTP/1.1", headerFields: r.headers)!
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: r.body)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() {}

    private static func read(_ stream: InputStream) -> Data {
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while stream.hasBytesAvailable {
            let n = stream.read(&buffer, maxLength: buffer.count)
            if n <= 0 { break }
            data.append(buffer, count: n)
        }
        return data
    }
}

extension URLRequest {
    /// The fields of a form body.
    var formFields: [String: String] {
        let text = String(decoding: httpBody ?? Data(), as: UTF8.self)
        var out: [String: String] = [:]
        for pair in text.split(separator: "&") {
            let kv = pair.split(separator: "=", maxSplits: 1).map { String($0).removingPercentEncoding ?? String($0) }
            if kv.count == 2 { out[kv[0]] = kv[1] }
        }
        return out
    }

    var bearer: String? {
        value(forHTTPHeaderField: "Authorization").map { $0.replacingOccurrences(of: "Bearer ", with: "") }
    }
}

/// `SyncSummary` of a sync that finished.
func doneSummary(unacked: UInt32 = 0) -> SyncSummary {
    SyncSummary(rounds: 1, done: true, backoff: false, blocked: false, snapshots: 0, repairs: 0, unacked: unacked)
}

let emptyMediaReport = #"{"uploaded":0,"already_on_server":0,"too_large":[],"upload_failed":[],"downloaded":0,"unavailable":[],"download_failed":[]}"#

/// A thread-safe counter.
final class Counter: @unchecked Sendable {
    private let lock = NSLock()
    private var n = 0
    var value: Int { lock.withLock { n } }
    func increment() { lock.withLock { n += 1 } }
}

/// One device of an account on the test server: its own database,
/// settings and controller, signed in. `posts` counts `POST /v1/sync`
/// syncs; with `live`, the controller opens real live sockets.
@MainActor
final class TestDevice {
    let core: AppCore
    let sync: SyncController
    var settings: SyncSettings { sync.settings }
    let posts = Counter()

    init(dir: URL, name: String, account: String, server: URL,
         configuration: URLSessionConfiguration = .ephemeral, live: Bool = false) async throws {
        core = makeCore(in: dir, name: "\(name).sqlite")
        var engine = SyncEngine.core(core)
        let events = engine.events
        let posts = posts
        engine.events = { t in
            posts.increment()
            return try await events(t)
        }
        sync = SyncController(core: core, settings: isolatedSettings(), configuration: configuration, engine: engine)
        if live {
            sync.openSocket = { url, token in URLSessionLiveSocket(url: url, token: token, configuration: configuration) }
        }
        try await sync.signIn(subject: account, server: server.absoluteString)
    }

    /// Ends the socket and removes the settings.
    func destroy() {
        sync.closeLive()
        sync.stopPeriodic()
        sync.settings.destroy()
    }
}

/// Polls an async `condition` until it holds, for up to `timeout`
/// seconds; returns the time it took, or nil after a failure.
@MainActor
@discardableResult
func eventuallyAsync(_ what: String, timeout: TimeInterval = 5, _ condition: () async throws -> Bool) async rethrows -> TimeInterval? {
    let start = Date()
    while try await !condition() {
        if Date().timeIntervalSince(start) > timeout {
            XCTFail("timed out: \(what)")
            return nil
        }
        try? await Task.sleep(for: .milliseconds(20))
    }
    return Date().timeIntervalSince(start)
}

/// A dev-issuer token for `subject` that expires in `ttl` seconds.
func devToken(_ server: URL, _ subject: String, ttl: Int) async throws -> String {
    var request = URLRequest(url: server.appendingPathComponent("dev-issuer/token"))
    request.httpMethod = "POST"
    request.setValue("application/json", forHTTPHeaderField: "Content-Type")
    request.httpBody = try JSONSerialization.data(withJSONObject: ["sub": subject, "ttl_s": ttl])
    let (data, _) = try await URLSession.shared.data(for: request)
    let object = try JSONSerialization.jsonObject(with: data) as? [String: Any]
    return try XCTUnwrap(object?["access_token"] as? String)
}

/// Prints a measured number in the test log (`INZA-NUMBER name: value`),
/// for the stress and fault reports.
func recordNumber(_ name: String, _ value: Double, _ unit: String) {
    print("INZA-NUMBER \(name): \(String(format: "%.3f", value)) \(unit)")
}
