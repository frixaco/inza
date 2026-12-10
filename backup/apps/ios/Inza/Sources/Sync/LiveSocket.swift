// The live channel (SYNC §8.7): one WebSocket on `GET /v1/sync/live`
// while the app is open. The core makes and applies the messages
// (`liveRequest`, `liveMessage`); SyncController decides when to use it.
// This file has only the socket.

import Foundation

/// One live socket. Every callback comes on the main queue; `onClose`
/// comes once, also after `close()`.
@MainActor
protocol LiveSocket: AnyObject {
    var onOpen: (() -> Void)? { get set }
    var onMessage: ((Data) -> Void)? { get set }
    /// The close code: 4001 when the token expired (§8.1), 0 when the
    /// connection failed with no close frame.
    var onClose: ((Int) -> Void)? { get set }
    func send(_ data: Data)
    /// Sends a ping; `pong` gets true when the pong came back.
    func ping(_ pong: @escaping @MainActor (Bool) -> Void)
    func close()
}

/// Opens a live socket on `server` with a JWT.
typealias LiveSocketFactory = @MainActor (_ server: URL, _ token: String) -> LiveSocket

/// The socket URL of a server: `ws(s)://host/v1/sync/live`.
func liveURL(_ server: URL) -> URL? {
    guard var c = URLComponents(url: server.appendingPathComponent("v1/sync/live"), resolvingAgainstBaseURL: false) else { return nil }
    c.scheme = c.scheme == "https" ? "wss" : "ws"
    return c.url
}

/// Whether a live message is a reply to a request: a `SyncResponse` is a
/// CBOR map whose key 0 is an integer; a push (a bare `SyncOk`) has the
/// epoch, a byte string, at key 0 (crates/server/src/live.rs). Nil for a
/// zstd frame (§12), which cannot be told without decoding.
func isLiveReply(_ b: Data) -> Bool? {
    let b = [UInt8](b.prefix(16))
    if b.starts(with: [0x28, 0xB5, 0x2F, 0xFD]) { return nil }
    guard let first = b.first, first >> 5 == 5 else { return nil }
    let info = Int(first & 0x1F)
    // The map length is in the first byte up to 23, else in the next 1,
    // 2, 4 or 8 bytes; 31 is an indefinite map.
    let at = info < 24 || info == 31 ? 1 : info <= 27 ? 1 + (1 << (info - 24)) : -1
    guard at > 0, at + 1 < b.count, b[at] == 0x00 else { return nil }
    return b[at + 1] >> 5 == 0
}

/// A live socket on URLSession.
@MainActor
final class URLSessionLiveSocket: NSObject, LiveSocket, URLSessionWebSocketDelegate {
    var onOpen: (() -> Void)?
    var onMessage: ((Data) -> Void)?
    var onClose: ((Int) -> Void)?

    private var session: URLSession!
    private var task: URLSessionWebSocketTask!
    private var closed = false

    init(url: URL, token: String, configuration: URLSessionConfiguration) {
        super.init()
        let config = configuration.copy() as! URLSessionConfiguration
        config.waitsForConnectivity = false
        // A socket that cannot open fails in this time.
        config.timeoutIntervalForRequest = 20
        session = URLSession(configuration: config, delegate: self, delegateQueue: .main)
        var request = URLRequest(url: url)
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        task = session.webSocketTask(with: request)
        // A reply can hold 1 MiB of events, compressed or not (§8.6).
        task.maximumMessageSize = 17 * 1024 * 1024
        task.resume()
        receive()
    }

    private func receive() {
        task.receive { [weak self] result in
            DispatchQueue.main.async {
                guard let self, !self.closed else { return }
                switch result {
                case let .success(.data(data)):
                    self.onMessage?(data)
                    self.receive()
                case .success:
                    self.receive() // text: not part of the protocol
                case .failure:
                    self.finish(self.task.closeCode.rawValue)
                }
            }
        }
    }

    func send(_ data: Data) {
        task.send(.data(data)) { [weak self] error in
            guard error != nil else { return }
            DispatchQueue.main.async { self?.close() }
        }
    }

    func ping(_ pong: @escaping @MainActor (Bool) -> Void) {
        task.sendPing { error in
            DispatchQueue.main.async { pong(error == nil) }
        }
    }

    func close() {
        task.cancel(with: .normalClosure, reason: nil)
        finish(0)
    }

    private func finish(_ code: Int) {
        guard !closed else { return }
        closed = true
        session.invalidateAndCancel()
        onClose?(code)
    }

    nonisolated func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didOpenWithProtocol protocol: String?) {
        MainActor.assumeIsolated { onOpen?() }
    }

    nonisolated func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didCloseWith closeCode: URLSessionWebSocketTask.CloseCode, reason: Data?) {
        MainActor.assumeIsolated { finish(closeCode.rawValue) }
    }

    nonisolated func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        MainActor.assumeIsolated { finish((task as? URLSessionWebSocketTask)?.closeCode.rawValue ?? 0) }
    }
}
