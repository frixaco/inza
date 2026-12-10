// Shared helpers: a fresh account store with the sample deck, isolated
// sync settings, a manual clock, a URL stub, and the dev server from
// `scripts/test-ios.sh` (`TEST_RUNNER_INZA_SYNC_SERVER`).

import Foundation
import UIKit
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
    return try await core.applyImport(package, choices: choices)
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
    func signInForTest(server: String, account: String) {
        serverURL = server
        self.account = account
        method = .dev
        credential = Credential(accessToken: "test-token", expires: Date().addingTimeInterval(3600))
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
        /// Instead of `body`: this many spaces, sent 1 MiB at a time
        /// until the client stops loading.
        var stream: Int?

        static func json(_ object: Any, status: Int = 200) -> Response {
            Response(status: status, body: try! JSONSerialization.data(withJSONObject: object))
        }

        /// `total` bytes; `declared` adds a Content-Length of that size.
        static func large(_ total: Int, declared: Bool) -> Response {
            var r = Response(stream: total)
            if declared { r.headers["Content-Length"] = String(total) }
            return r
        }
    }

    private var stopped = false
    private var thread: Thread?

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
            if let total = r.stream {
                // One chunk per turn of this thread's run loop, so a
                // `stopLoading` (on the same thread) ends the stream.
                thread = Thread.current
                sendChunk(NSNumber(value: total))
                return
            }
            client?.urlProtocol(self, didLoad: r.body)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    @objc private func sendChunk(_ left: NSNumber) {
        guard !stopped else { return }
        let n = min(left.intValue, 1 << 20)
        guard n > 0 else { return client!.urlProtocolDidFinishLoading(self) }
        client?.urlProtocol(self, didLoad: Data(repeating: 0x20, count: n))
        perform(#selector(sendChunk), on: thread!, with: NSNumber(value: left.intValue - n), waitUntilDone: false,
                modes: [RunLoop.Mode.default.rawValue])
    }

    override func stopLoading() { stopped = true }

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

/// An HTTP server on 127.0.0.1 that answers each request with `total`
/// spaces (with a Content-Length when `declared`), written until the
/// client closes the connection: `sent()` is what the socket took, so a
/// client that stops reading stops the server near its limit plus what
/// the sockets buffer.
final class EndlessServer: @unchecked Sendable {
    let url: URL
    private let listener: Int32
    private let lock = NSCondition()
    private var bytes = 0
    private var open = 0
    private var served = 0

    init(total: Int, declared: Bool) throws {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
        var len = socklen_t(MemoryLayout<sockaddr_in>.size)
        let ok = withUnsafeMutablePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(fd, $0, len) == 0 && listen(fd, 8) == 0 && getsockname(fd, $0, &len) == 0
            }
        }
        listener = fd
        guard ok else {
            close(fd)
            throw URLError(.cannotConnectToHost)
        }
        url = URL(string: "http://127.0.0.1:\(UInt16(bigEndian: addr.sin_port))")!
        Thread.detachNewThread { [self] in
            while true {
                let c = accept(fd, nil, nil)
                if c < 0 { return }
                lock.lock()
                open += 1
                lock.unlock()
                Thread.detachNewThread { self.serve(c, total: total, declared: declared) }
            }
        }
    }

    deinit { close(listener) }

    private func serve(_ c: Int32, total: Int, declared: Bool) {
        var on: Int32 = 1
        setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
        // The whole request: its head, then the body it declares.
        var request = [UInt8]()
        var buffer = [UInt8](repeating: 0, count: 65536)
        while true {
            let text = String(decoding: request, as: UTF8.self)
            if let end = text.range(of: "\r\n\r\n") {
                let length = text[..<end.lowerBound].split(separator: "\r\n")
                    .first { $0.lowercased().hasPrefix("content-length:") }
                    .flatMap { Int($0.split(separator: ":")[1].trimmingCharacters(in: .whitespaces)) } ?? 0
                if request.count >= text[..<end.upperBound].utf8.count + length { break }
            }
            let n = read(c, &buffer, buffer.count)
            if n <= 0 { break }
            request += buffer[..<n]
        }
        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n" + (declared ? "Content-Length: \(total)\r\n" : "")
            + "Connection: close\r\n\r\n"
        var ok = write(c, head, head.utf8.count) > 0
        let chunk = [UInt8](repeating: 0x20, count: 1 << 16)
        var sent = 0
        while ok, sent < total {
            let n = chunk.withUnsafeBytes { write(c, $0.baseAddress, min(chunk.count, total - sent)) }
            ok = n > 0
            if ok { sent += n }
        }
        close(c)
        lock.lock()
        bytes += sent
        open -= 1
        served += 1
        lock.broadcast()
        lock.unlock()
    }

    /// The body bytes the server got out, once every connection so far
    /// has ended (at most 30 s).
    func sent() -> Int {
        lock.lock()
        defer { lock.unlock() }
        let deadline = Date().addingTimeInterval(30)
        while open > 0 || served == 0, lock.wait(until: deadline) {}
        return bytes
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

/// Writes an Open Deck package folder with `count` notes, 1000 per file;
/// `note(i)` is the YAML list item of note i (default: a short
/// prompt_response). `assets` are files under `assets/`.
func writeDeck(in dir: URL, id: String, title: String, count: Int,
               assets: [String: Data] = [:], note: (Int) -> String = { i in
                   "  - {id: n\(i), type: prompt_response, tags: [stress/t\(i % 20)], prompt: \"Question \(i) about item \(i * 7)\", answer: \"Answer \(i)\"}\n"
               }) throws -> URL {
    let root = dir.appendingPathComponent("deck-\(UUID().uuidString)", isDirectory: true)
    let notes = root.appendingPathComponent("notes", isDirectory: true)
    try FileManager.default.createDirectory(at: notes, withIntermediateDirectories: true)
    try "format: open-deck\nid: \(id)\ntitle: \(title)\n".write(to: root.appendingPathComponent("deck.yaml"), atomically: true, encoding: .utf8)
    var file = 0
    for start in stride(from: 0, to: max(count, 1), by: 1000) {
        var yaml = "notes:\n"
        if count == 0 { yaml = "notes: []\n" }
        for i in start..<min(count, start + 1000) { yaml += note(i) }
        try yaml.write(to: notes.appendingPathComponent(String(format: "%05d.yaml", file)), atomically: true, encoding: .utf8)
        file += 1
    }
    for (path, data) in assets {
        let url = root.appendingPathComponent("assets/\(path)")
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try data.write(to: url)
    }
    return root
}

/// The large account of the performance and stress tests: 20 000 notes in
/// one deck plus 9 decks of 50. The import is the slow part, so the test
/// run imports it once (its times and size go to the log) and removes it at
/// the end. Tests may study in it (up to 9999 new cards a day); none
/// depends on which cards were studied.
@MainActor
enum LargeAccount {
    static let notes = 20_000
    private static var shared: (dir: URL, core: AppCore, deck: String)?

    static func open() async throws -> (core: AppCore, deck: String) {
        if let s = shared { return (s.core, s.deck) }
        let dir = try temporaryDirectory()
        let core = makeCore(in: dir)
        let package = try writeDeck(in: dir, id: "stress/big", title: "Big", count: notes)
        let before = memoryMB()
        var start = Date()
        let prepared = try prepareImport(path: package.path)
        recordNumber("prepare 20000 notes", Date().timeIntervalSince(start), "s")
        start = Date()
        let deck = try await core.applyImport(prepared)
        recordNumber("import 20000 notes", Date().timeIntervalSince(start), "s")
        for i in 0..<9 {
            try await importDeck(at: try writeDeck(in: dir, id: "stress/small\(i)", title: "Small \(i)", count: 50), into: core)
        }
        let size = (try? FileManager.default.attributesOfItem(atPath: core.url.path)[.size] as? Int) ?? 0
        recordNumber("database size", Double(size) / 1_048_576, "MB")
        // Several tests study in this deck: the day's new-card limit must
        // not run out between them.
        var preset = try await core.preset(deck: deck)
        preset["new_per_day"] = 9999
        try await core.setPreset(preset)
        shared = (dir, core, deck)
        XCTestObservationCenter.shared.addTestObserver(Cleanup(dir: dir))
        // The account in use: its study queue and a search are read once.
        _ = try await core.queue(decks: [deck])
        _ = try await core.search(SearchQuery(limit: BrowseViewController.pageSize))
        let open = memoryMB()
        recordNumber("memory footprint with the large account open", open.footprint, "MB")
        recordNumber("memory footprint growth from the import to the open account", open.footprint - before.footprint, "MB")
        recordNumber("resident memory with the large account open", open.resident, "MB")
        return (core, deck)
    }

    private final class Cleanup: NSObject, XCTestObservation {
        let dir: URL
        init(dir: URL) { self.dir = dir }
        func testBundleDidFinish(_ testBundle: Bundle) { try? FileManager.default.removeItem(at: dir) }
    }
}

/// This process's memory in MB: the footprint, which iOS counts against
/// an app's memory limit (Xcode's memory gauge), and the resident size,
/// which also counts the shared system libraries the process maps.
func memoryMB() -> (footprint: Double, resident: Double) {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
    let r = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) }
    }
    guard r == KERN_SUCCESS else { return (0, 0) }
    return (Double(info.phys_footprint) / 1_048_576, Double(info.resident_size) / 1_048_576)
}

/// Imports a package folder; returns its deck ID.
@discardableResult
func importDeck(at url: URL, into core: AppCore) async throws -> String {
    let package = try prepareImport(path: url.path)
    return try await core.applyImport(package)
}

/// The fault proxy of scripts/test-ios.sh (fault-proxy.py), or a skip.
struct FaultProxy {
    /// The sync server through the proxy.
    let server: URL
    let control: URL

    static func fromEnvironment() throws -> FaultProxy {
        let env = ProcessInfo.processInfo.environment
        guard let server = env["INZA_FAULT_SERVER"].flatMap(URL.init(string:)),
              let control = env["INZA_FAULT_PROXY"].flatMap(URL.init(string:)) else {
            throw XCTSkip("run scripts/test-ios.sh to test with the fault proxy")
        }
        return FaultProxy(server: server, control: control)
    }

    /// One control call (see fault-proxy.py).
    @discardableResult
    func post(_ path: String, _ query: [String: String] = [:]) async throws -> [String: Any] {
        var c = URLComponents(url: control.appendingPathComponent(path), resolvingAgainstBaseURL: false)!
        c.queryItems = query.map { URLQueryItem(name: $0.key, value: $0.value) }
        var request = URLRequest(url: c.url!)
        request.httpMethod = path == "stats" ? "GET" : "POST"
        request.timeoutInterval = 120
        let (data, response) = try await URLSession.shared.data(for: request)
        XCTAssertEqual((response as? HTTPURLResponse)?.statusCode, 200, "proxy \(path): \(String(decoding: data, as: UTF8.self))")
        return (try? JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
    }

    /// Adds a rule; `drop` resets the open connections, so the next
    /// request goes on a new one.
    func rule(_ mode: String, route: String = "server", match: String = "", count: Int = 1, drop: Bool = true, _ more: [String: String] = [:]) async throws {
        var q = more
        q["mode"] = mode
        q["route"] = route
        q["match"] = match
        q["count"] = String(count)
        if drop { q["drop"] = "1" }
        try await post("rule", q)
    }

    func reset() async throws { try await post("reset") }
}

extension UIView {
    /// This view and every view under it.
    var allSubviews: [UIView] { [self] + subviews.flatMap(\.allSubviews) }
    /// The labels in this view and its subviews.
    var labels: [UILabel] { allSubviews.compactMap { $0 as? UILabel } }
}
