// The network under sync: the core's HTTP transport on URLSession, the
// network status that starts a sync when the connection returns, and the
// stand-in for no network (`-simulateOffline`).

import Foundation
import Network

/// The core's `HttpTransport`: one blocking request, never on the main
/// thread. Server paths (`/v1/...`) get the base URL and the JWT, one at a
/// time. Absolute URLs are presigned object-store URLs for media (SYNC §10):
/// sent unchanged, without the JWT, from up to 6 core threads at once.
/// The last server reply is kept, so the controller can tell a refused
/// token (401), an old app (426) and a busy server (429, `Retry-After`)
/// from no network.
final class URLSessionTransport: HttpTransport, @unchecked Sendable {
    /// The server's answer to the last server request; `status` 0: no
    /// answer (no network, server down).
    struct Reply: Equatable {
        var status: UInt16
        var retryAfter: TimeInterval?
        /// The sentence for an answer over its limit (`AnswerTooLarge`).
        var tooLarge: String?
    }

    private let base: URL
    private let token: String
    private let session: URLSession
    private let lock = NSLock()
    private var last: Reply?

    init(base: URL, token: String, configuration: URLSessionConfiguration = .ephemeral) {
        self.base = base
        self.token = token
        let config = configuration.copy() as! URLSessionConfiguration
        config.timeoutIntervalForRequest = 60
        config.waitsForConnectivity = false
        config.httpMaximumConnectionsPerHost = 6
        session = URLSession(configuration: config)
    }

    deinit { session.finishTasksAndInvalidate() }

    var lastReply: Reply? {
        lock.lock()
        defer { lock.unlock() }
        return last
    }

    func request(method: String, path: String, contentType: String?, range: String?, body: Data) -> HttpReply {
        let absolute = path.hasPrefix("https://") || path.hasPrefix("http://")
        guard let url = absolute ? URL(string: path) : URL(string: path, relativeTo: base) else {
            return HttpReply(status: 0, contentType: "", body: Data(), retryAfterMs: nil, error: "bad path \(path)")
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        // The presigned URL carries its own signature: the JWT must not go
        // to the object store, and S3 refuses a second authorization.
        if !absolute { request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
        if let contentType {
            request.setValue(contentType, forHTTPHeaderField: "Content-Type")
        } else if method == "PUT" {
            // Neutral and unsigned; stops the system from adding a form type.
            request.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
        }
        if let range { request.setValue(range, forHTTPHeaderField: "Range") }
        if method != "GET" { request.httpBody = body }

        let done = DispatchSemaphore(value: 0)
        nonisolated(unsafe) var reply = HttpReply(status: 0, contentType: "", body: Data(), retryAfterMs: nil, error: "no reply")
        let limit = absolute ? AnswerLimit.media : AnswerLimit.server
        LimitedRead.start(session, request, limit: limit) { response, data, error in
            defer { done.signal() }
            // An answer over its limit came from the server: its status
            // stays, so the sync fails with the sentence, not as offline.
            if let error, !(error is AnswerTooLarge) {
                reply = HttpReply(status: 0, contentType: "", body: Data(), retryAfterMs: nil, error: error.localizedDescription)
                return
            }
            guard let http = response else { return }
            let retry = http.value(forHTTPHeaderField: "Retry-After").flatMap(Self.retryAfterMs)
            reply = HttpReply(
                status: UInt16(clamping: http.statusCode),
                contentType: http.value(forHTTPHeaderField: "Content-Type") ?? "",
                body: data, retryAfterMs: retry, error: error?.localizedDescription)
        }
        done.wait()
        if !absolute {
            lock.lock()
            last = Reply(status: reply.status, retryAfter: reply.retryAfterMs.map { TimeInterval($0) / 1000 },
                         tooLarge: reply.status == 0 ? nil : reply.error)
            lock.unlock()
        }
        return reply
    }

    /// `Retry-After` in whole seconds (RFC 9110 §10.2.3), as milliseconds;
    /// a value too large for them saturates. Anything else (a date, a
    /// sign, a fraction) is ignored: the backoff applies.
    static func retryAfterMs(_ header: String) -> UInt64? {
        let digits = header.trimmingCharacters(in: .whitespaces)
        guard !digits.isEmpty, digits.allSatisfy(\.isASCII), digits.allSatisfy(\.isNumber) else { return nil }
        guard let seconds = UInt64(digits) else { return .max }
        let (ms, overflow) = seconds.multipliedReportingOverflow(by: 1000)
        return overflow ? .max : ms
    }
}

/// The most Inza reads of one answer, so a hostile or broken server cannot
/// fill the memory with an endless body.
enum AnswerLimit {
    /// A sync or API answer (SYNC §8.6: the server also stops at 16 MiB).
    static let server = Limit(bytes: 16 << 20, sender: "The server")
    /// A media file from the object store (SYNC §10, DECK §1).
    static let media = Limit(bytes: 100 << 20, sender: "The media store")
    /// The issuer's metadata and token answers.
    static let issuer = Limit(bytes: 1 << 20, sender: "The sign-in server")

    struct Limit: Sendable {
        var bytes: Int
        /// Who sent the answer, for the sentence.
        var sender: String
    }
}

/// An answer larger than its limit, declared or sent.
struct AnswerTooLarge: LocalizedError, Equatable {
    var limit: AnswerLimit.Limit

    var errorDescription: String? {
        "\(limit.sender) sent an answer larger than \(limit.bytes >> 20) MiB. Inza stopped reading it."
    }

    static func == (a: Self, b: Self) -> Bool { a.errorDescription == b.errorDescription }
}

/// One request whose answer is read up to a limit: a larger declared
/// length cancels it before the body, and a body that grows past the
/// limit cancels it at that point (`AnswerTooLarge`, with the response).
final class LimitedRead: NSObject, URLSessionDataDelegate, @unchecked Sendable {
    typealias Done = @Sendable (HTTPURLResponse?, Data, Error?) -> Void

    private let limit: AnswerLimit.Limit
    private let done: Done
    // Only on the session's serial delegate queue.
    private var response: HTTPURLResponse?
    private var data = Data()
    private var tooLarge = false

    private init(limit: AnswerLimit.Limit, done: @escaping Done) {
        self.limit = limit
        self.done = done
    }

    @discardableResult
    static func start(_ session: URLSession, _ request: URLRequest, limit: AnswerLimit.Limit, done: @escaping Done) -> URLSessionDataTask {
        let task = session.dataTask(with: request)
        // The task keeps its delegate until it completes.
        task.delegate = LimitedRead(limit: limit, done: done)
        task.resume()
        return task
    }

    /// The answer of `request`, read up to `limit`; throws like
    /// `URLSession.data(for:)`, or `AnswerTooLarge`.
    static func data(_ session: URLSession, _ request: URLRequest, limit: AnswerLimit.Limit) async throws -> (Data, URLResponse?) {
        let box = TaskBox()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                box.set(start(session, request, limit: limit) { response, data, error in
                    if let error { return continuation.resume(throwing: error) }
                    continuation.resume(returning: (data, response))
                })
            }
        } onCancel: {
            box.cancel()
        }
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
                    completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        self.response = response as? HTTPURLResponse
        if response.expectedContentLength > limit.bytes {
            tooLarge = true
            return completionHandler(.cancel)
        }
        completionHandler(.allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        guard !tooLarge else { return }
        guard self.data.count + data.count <= limit.bytes else {
            tooLarge = true
            self.data = Data()
            return dataTask.cancel()
        }
        self.data.append(data)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        if tooLarge { return done(response, Data(), AnswerTooLarge(limit: limit)) }
        done(error == nil ? response : nil, data, error)
    }

    /// The task of `data`, for its cancellation.
    private final class TaskBox: @unchecked Sendable {
        private let lock = NSLock()
        private var task: URLSessionTask?
        private var cancelled = false

        func set(_ t: URLSessionTask) {
            lock.lock()
            task = t
            let c = cancelled
            lock.unlock()
            if c { t.cancel() }
        }

        func cancel() {
            lock.lock()
            cancelled = true
            let t = task
            lock.unlock()
            t?.cancel()
        }
    }
}

/// Whether the current network is unmetered (not expensive, not
/// constrained): media prefetch runs only there (SYNC §10, “on Wi-Fi”).
final class NetworkStatus: @unchecked Sendable {
    static let shared = NetworkStatus()

    private let monitor = NWPathMonitor()
    private let lock = NSLock()
    private var path: NWPath?

    /// Posted on the main queue when the network becomes available.
    static let didConnect = Notification.Name("InzaNetworkDidConnect")

    private init() {
        monitor.pathUpdateHandler = { [weak self] path in
            guard let self else { return }
            self.lock.lock()
            let was = self.path?.status
            self.path = path
            self.lock.unlock()
            if path.status == .satisfied, was != nil, was != .satisfied {
                DispatchQueue.main.async { NotificationCenter.default.post(name: Self.didConnect, object: nil) }
            }
        }
        monitor.start(queue: DispatchQueue(label: "app.inza.network"))
    }

    var isUnmetered: Bool {
        lock.lock()
        defer { lock.unlock() }
        let path = self.path ?? monitor.currentPath
        return path.status == .satisfied && !path.isExpensive && !path.isConstrained
    }
}

/// Every request fails with "not connected" (`-simulateOffline YES`).
final class NoNetwork: URLProtocol {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() { client?.urlProtocol(self, didFailWithError: URLError(.notConnectedToInternet)) }
    override func stopLoading() {}
}
