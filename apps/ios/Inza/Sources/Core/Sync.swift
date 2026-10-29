// Sync with the Inza server: the core does the protocol and encoding
// (SYNC §8, §12); the app gives it HTTP through URLSession and the JWT.
//
// Sign-in: `AuthProvider` is the seam. The dev issuer (a local server built
// with `dev-issuer`) mints a token for any `sub`. WorkOS AuthKit PKCE
// (ABOUT.md, Auth) plugs in as another provider.

import Foundation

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

/// The sync settings, in user defaults. The token is a short-lived dev
/// token; a real login keeps its refresh token in the keychain.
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

    static var token: String? {
        get { defaults.string(forKey: "sync.token") }
        set { defaults.set(newValue, forKey: "sync.token") }
    }

    static var tokenExpires: Date? {
        get { defaults.object(forKey: "sync.tokenExpires") as? Date }
        set { defaults.set(newValue, forKey: "sync.tokenExpires") }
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
        tokenExpires = nil
    }
}

/// The core's `HttpTransport`: one blocking request on the core queue. The
/// core never calls it on the main thread.
final class URLSessionTransport: HttpTransport, @unchecked Sendable {
    private let base: URL
    private let token: String
    private let session: URLSession

    init(base: URL, token: String) {
        self.base = base
        self.token = token
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 30
        config.waitsForConnectivity = false
        session = URLSession(configuration: config)
    }

    func request(method: String, path: String, contentType: String?, range: String?, body: Data) -> HttpReply {
        guard let url = URL(string: path, relativeTo: base) else {
            return HttpReply(status: 0, contentType: "", body: Data(), retryAfterMs: nil, error: "bad path \(path)")
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        if let contentType { request.setValue(contentType, forHTTPHeaderField: "Content-Type") }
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

@MainActor
final class SyncController {
    static let shared = SyncController()

    private(set) var isSyncing = false
    static let didFinish = Notification.Name("InzaSyncDidFinish")

    func signIn(subject: String, server: String) async throws {
        guard let url = URL(string: server) else { throw SyncError.signIn("The server URL is not valid.") }
        let (token, expires) = try await DevIssuerAuth(subject: subject).token(server: url)
        SyncSettings.serverURL = server
        SyncSettings.subject = subject
        SyncSettings.token = token
        SyncSettings.tokenExpires = expires
    }

    private func validToken(server: URL) async throws -> String {
        if let token = SyncSettings.token, let expires = SyncSettings.tokenExpires, expires > Date().addingTimeInterval(60) {
            return token
        }
        guard let subject = SyncSettings.subject else { throw SyncError.notSignedIn }
        let (token, expires) = try await DevIssuerAuth(subject: subject).token(server: server)
        SyncSettings.token = token
        SyncSettings.tokenExpires = expires
        return token
    }

    /// Syncs once. Returns a short summary for settings.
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
            return text
        } catch {
            SyncSettings.lastResult = "Failed: \(describe(error))"
            throw error
        }
    }
}
