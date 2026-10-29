// Sync with the Inza server: the core does the protocol and encoding
// (SYNC §8, §12); the app gives it HTTP through URLSession and the JWT.
//
// Sign-in: `AuthProvider` is the seam. The dev issuer (a local server built
// with `dev-issuer`) mints a token for any `sub`. WorkOS AuthKit PKCE
// (ABOUT.md, Auth) plugs in as another provider.

import Foundation
import Network

/// Gets an access token for the server.
protocol AuthProvider: Sendable {
    func token(server: URL) async throws -> (token: String, expires: Date)
}

/// `POST {server}/dev-issuer/token {"sub": ...}` on a development server.
struct DevIssuerAuth: AuthProvider {
    let subject: String

    func token(server: URL) async throws -> (token: String, expires: Date) {
        var request = URLRequest(url: server.appendingPathComponent("dev-issuer/token"))
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONSerialization.data(withJSONObject: ["sub": subject])
        request.timeoutInterval = 15
        let (data, response) = try await URLSession.shared.data(for: request)
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard status == 200,
              let object = try JSONSerialization.jsonObject(with: data) as? [String: Any],
              let token = object["access_token"] as? String else {
            throw SyncError.signIn("The server did not issue a token (HTTP \(status)). Is it running with the dev issuer?")
        }
        let ttl = (object["expires_in"] as? Double) ?? 3600
        return (token, Date().addingTimeInterval(ttl))
    }
}

enum SyncError: LocalizedError {
    case signIn(String)
    case notSignedIn

    var errorDescription: String? {
        switch self {
        case let .signIn(message): message
        case .notSignedIn: "Sign in to sync."
        }
    }
}

/// The sync settings: the server and account in user defaults, the access
/// token and its expiry in the keychain.
struct SyncSettings {
    private static var defaults: UserDefaults { .standard }

    static var serverURL: String {
        get { defaults.string(forKey: "sync.server") ?? "http://localhost:8080" }
        set { defaults.set(newValue, forKey: "sync.server") }
    }

    static var subject: String? {
        get { defaults.string(forKey: "sync.subject") }
        set { defaults.set(newValue, forKey: "sync.subject") }
    }

    private struct StoredToken: Codable {
        var token: String
        var expires: Date
    }

    /// The access token and when it expires, from the keychain.
    static var token: (token: String, expires: Date)? {
        get {
            dropLegacyToken()
            guard let data = Keychain.data("token"),
                  let stored = try? JSONDecoder().decode(StoredToken.self, from: data) else { return nil }
            return (stored.token, stored.expires)
        }
        set {
            dropLegacyToken()
            Keychain.set(newValue.flatMap { try? JSONEncoder().encode(StoredToken(token: $0.token, expires: $0.expires)) }, for: "token")
        }
    }

    /// Earlier builds kept the token in user defaults: remove it.
    private static func dropLegacyToken() {
        guard defaults.object(forKey: "sync.token") != nil || defaults.object(forKey: "sync.tokenExpires") != nil else { return }
        defaults.removeObject(forKey: "sync.token")
        defaults.removeObject(forKey: "sync.tokenExpires")
    }

    static var lastMedia: String? {
        get { defaults.string(forKey: "sync.lastMedia") }
        set { defaults.set(newValue, forKey: "sync.lastMedia") }
    }

    static var lastSync: Date? {
        get { defaults.object(forKey: "sync.last") as? Date }
        set { defaults.set(newValue, forKey: "sync.last") }
    }

    static var lastResult: String? {
        get { defaults.string(forKey: "sync.lastResult") }
        set { defaults.set(newValue, forKey: "sync.lastResult") }
    }

    static var isSignedIn: Bool { subject != nil }

    static func signOut() {
        subject = nil
        token = nil
    }
}

/// The core's `HttpTransport`: one blocking request, never on the main
/// thread. Server paths (`/v1/...`) get the base URL and the JWT, one at a
/// time. Absolute URLs are presigned object-store URLs for media (SYNC §10):
/// sent unchanged, without the JWT, from up to 6 core threads at once.
/// Every stored property is immutable and URLSession is thread-safe, so
/// concurrent calls share nothing mutable.
final class URLSessionTransport: HttpTransport, @unchecked Sendable {
    private let base: URL
    private let token: String
    private let session: URLSession

    init(base: URL, token: String) {
        self.base = base
        self.token = token
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 60
        config.waitsForConnectivity = false
        config.httpMaximumConnectionsPerHost = 6
        session = URLSession(configuration: config)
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
            let retry = (http.value(forHTTPHeaderField: "Retry-After")).flatMap(Double.init).map { UInt64($0 * 1000) }
            reply = HttpReply(
                status: UInt16(clamping: http.statusCode),
                contentType: http.value(forHTTPHeaderField: "Content-Type") ?? "",
                body: data ?? Data(), retryAfterMs: retry, error: nil)
        }
        task.resume()
        done.wait()
        return reply
    }
}

/// Whether the current network is unmetered (not expensive, not
/// constrained): media prefetch runs only there (SYNC §10, “on Wi-Fi”).
final class NetworkStatus: @unchecked Sendable {
    static let shared = NetworkStatus()

    private let monitor = NWPathMonitor()
    private let lock = NSLock()
    private var path: NWPath?

    private init() {
        monitor.pathUpdateHandler = { [weak self] path in
            guard let self else { return }
            self.lock.lock()
            self.path = path
            self.lock.unlock()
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

/// `inza_core::MediaSyncReport`.
struct MediaSyncReport: Decodable {
    var uploaded: Int
    var alreadyOnServer: Int
    var tooLarge: [String]
    var uploadFailed: [String]
    var downloaded: Int
    var unavailable: [String]
    var downloadFailed: [String]

    var summary: String {
        var parts: [String] = []
        if uploaded > 0 { parts.append("\(uploaded) uploaded") }
        if downloaded > 0 { parts.append("\(downloaded) downloaded") }
        if !unavailable.isEmpty { parts.append("\(unavailable.count) not on the server yet") }
        let failed = uploadFailed.count + downloadFailed.count
        if failed > 0 { parts.append("\(failed) failed, retried at the next sync") }
        if !tooLarge.isEmpty { parts.append("\(tooLarge.count) over 100 MB") }
        return parts.isEmpty ? "Media up to date" : "Media: " + parts.joined(separator: ", ")
    }
}

/// `inza_core::MediaStatus`.
struct MediaStatus: Decodable {
    var local: Int
    var pendingUpload: Int
    var missing: Int
    var missingDueSoon: Int
}

@MainActor
final class SyncController {
    static let shared = SyncController()

    private(set) var isSyncing = false
    static let didFinish = Notification.Name("InzaSyncDidFinish")

    private init() {
        _ = NetworkStatus.shared
    }

    func signIn(subject: String, server: String) async throws {
        guard let url = URL(string: server) else { throw SyncError.signIn("The server URL is not valid.") }
        let token = try await DevIssuerAuth(subject: subject).token(server: url)
        SyncSettings.serverURL = server
        SyncSettings.subject = subject
        SyncSettings.token = token
    }

    private func validToken(server: URL) async throws -> String {
        if let stored = SyncSettings.token, stored.expires > Date().addingTimeInterval(60) {
            return stored.token
        }
        guard let subject = SyncSettings.subject else { throw SyncError.notSignedIn }
        let fresh = try await DevIssuerAuth(subject: subject).token(server: server)
        SyncSettings.token = fresh
        return fresh.token
    }

    /// The core's HTTP stack with a valid token, or nil when signed out.
    func transport() async -> URLSessionTransport? {
        guard SyncSettings.isSignedIn, let server = URL(string: SyncSettings.serverURL),
              let token = try? await validToken(server: server) else { return nil }
        return URLSessionTransport(base: server, token: token)
    }

    /// Syncs once: events, then media (uploads, and the prefetch of cards
    /// due soon on an unmetered network). Returns a short summary.
    @discardableResult
    func sync() async throws -> String {
        guard SyncSettings.isSignedIn else { throw SyncError.notSignedIn }
        guard !isSyncing else { return "Sync in progress" }
        guard let server = URL(string: SyncSettings.serverURL) else { throw SyncError.signIn("The server URL is not valid.") }
        isSyncing = true
        defer {
            isSyncing = false
            NotificationCenter.default.post(name: Self.didFinish, object: nil)
        }
        do {
            let token = try await validToken(server: server)
            let transport = URLSessionTransport(base: server, token: token)
            let summary = try await AppCore.shared.run { try $0.sync(http: transport) }
            var text = summary.done ? "Up to date" : "Partly synced"
            if summary.unacked > 0 { text += " · \(summary.unacked) waiting" }
            if summary.blocked { text = "Update Inza to apply new changes" }
            if summary.backoff { text += " · retrying later" }
            SyncSettings.lastSync = Date()
            SyncSettings.lastResult = text
            NotificationCenter.default.post(name: AppCore.didChange, object: nil)

            // Media after events, so the server counts the references.
            let options = NetworkStatus.shared.isUnmetered ? #"{"download":"due_soon"}"# : #"{"download":"none"}"#
            do {
                let json = try await AppCore.shared.run { try $0.syncMedia(http: transport, optionsJson: options) }
                SyncSettings.lastMedia = try AppCore.decode(MediaSyncReport.self, json).summary
            } catch {
                SyncSettings.lastMedia = "Media failed: \(describe(error))"
            }
            return text
        } catch {
            SyncSettings.lastResult = "Failed: \(describe(error))"
            throw error
        }
    }
}
