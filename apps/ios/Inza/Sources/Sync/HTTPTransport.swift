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
        let task = session.dataTask(with: request) { data, response, error in
            defer { done.signal() }
            if let error {
                reply = HttpReply(status: 0, contentType: "", body: Data(), retryAfterMs: nil, error: error.localizedDescription)
                return
            }
            guard let http = response as? HTTPURLResponse else { return }
            let retry = http.value(forHTTPHeaderField: "Retry-After").flatMap(Self.retryAfterMs)
            reply = HttpReply(
                status: UInt16(clamping: http.statusCode),
                contentType: http.value(forHTTPHeaderField: "Content-Type") ?? "",
                body: data ?? Data(), retryAfterMs: retry, error: nil)
        }
        task.resume()
        done.wait()
        if !absolute {
            lock.lock()
            last = Reply(status: reply.status, retryAfter: reply.retryAfterMs.map { TimeInterval($0) / 1000 })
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
