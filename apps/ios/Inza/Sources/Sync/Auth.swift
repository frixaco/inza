// Sign-in (ABOUT.md, Auth). The server names its issuer in its protected
// resource metadata (RFC 9728, `/.well-known/oauth-protected-resource`).
// A development server's own issuer (`…/dev-issuer`) mints a token for any
// account name. Any other issuer (WorkOS AuthKit, or any OIDC provider for
// self-hosting) signs in with the authorization code flow and PKCE
// (RFC 7636) in the system browser, then refreshes the token with its
// refresh token. Nothing here is specific to WorkOS.

import AuthenticationServices
import CryptoKit
import Foundation
import UIKit

/// An access token and what renews it.
struct Credential: Codable, Equatable, Sendable {
    var accessToken: String
    var expires: Date
    /// OAuth only: renews the access token at `tokenEndpoint`.
    var refreshToken: String?
    var tokenEndpoint: String?
    var clientID: String?
}

/// How the account signs in on its server.
enum SignInMethod: String, Sendable {
    /// The development issuer: a new token for the account name at any time.
    case dev
    /// OAuth with PKCE: a refresh token renews the access token.
    case oauth
}

enum SignInError: LocalizedError, Equatable {
    case badServerURL
    case insecureServer
    case unreachable(String)
    case notInzaServer(String)
    case needsAccountName
    case noClientID(String)
    case cancelled
    case denied(String)
    case stateMismatch
    case issuer(String)
    case expired

    var errorDescription: String? {
        switch self {
        case .badServerURL:
            "Enter the server address with http:// or https://, such as https://inza.example.com."
        case .insecureServer:
            "This server needs https://. Plain http:// works only for a server on this device or network."
        case let .unreachable(host):
            "Could not reach \(host). Check the address and the connection, then try again."
        case let .notInzaServer(host):
            "\(host) did not answer as an Inza server. Check the address."
        case .needsAccountName:
            "This is a development server. Enter an account name to sign in."
        case let .noClientID(issuer):
            "This build of Inza has no sign-in client ID for \(issuer), so it cannot open the sign-in page."
        case .cancelled:
            "Sign-in was cancelled."
        case let .denied(reason):
            "The sign-in page refused the sign-in: \(reason)."
        case .stateMismatch:
            "The sign-in answer did not match this sign-in. Try again."
        case let .issuer(message):
            "Sign-in failed: \(message)"
        case .expired:
            "The sign-in expired. Sign in again in Settings."
        }
    }
}

/// What the server's metadata says about sign-in.
struct ServerAuth: Equatable, Sendable {
    enum Method: Equatable, Sendable {
        /// `POST {issuer}/token {"sub": …}`.
        case dev(token: URL)
        case oauth(authorize: URL, token: URL)
    }

    var server: URL
    /// The resource the tokens are for (RFC 8707): the server.
    var resource: String
    var issuer: String
    var method: Method
}

/// One authorization request in the browser (RFC 6749 §4.1, RFC 7636).
struct AuthorizationRequest: Sendable {
    var url: URL
    var state: String
    var verifier: String
    var redirect: String
    var clientID: String
    var tokenEndpoint: URL
}

/// Opens the sign-in page and returns the callback URL (the system browser
/// in the app, a fake in tests).
@MainActor
protocol BrowserSignIn {
    func open(_ url: URL, callbackScheme: String) async throws -> URL
}

/// `ASWebAuthenticationSession` over the key window.
@MainActor
final class SystemBrowserSignIn: NSObject, BrowserSignIn, ASWebAuthenticationPresentationContextProviding {
    private var session: ASWebAuthenticationSession?

    func open(_ url: URL, callbackScheme: String) async throws -> URL {
        try await withCheckedThrowingContinuation { continuation in
            let session = ASWebAuthenticationSession(url: url, callback: .customScheme(callbackScheme)) { url, error in
                if let url {
                    continuation.resume(returning: url)
                } else if let error = error as? ASWebAuthenticationSessionError, error.code == .canceledLogin {
                    continuation.resume(throwing: SignInError.cancelled)
                } else {
                    continuation.resume(throwing: error ?? SignInError.cancelled)
                }
            }
            session.presentationContextProvider = self
            self.session = session
            if !session.start() { continuation.resume(throwing: SignInError.cancelled) }
        }
    }

    nonisolated func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        MainActor.assumeIsolated {
            UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
                .flatMap(\.windows).first { $0.isKeyWindow } ?? ASPresentationAnchor()
        }
    }
}

/// The HTTP side of sign-in.
struct Auth: Sendable {
    let session: URLSession

    static let redirectScheme = "inza"
    static let redirect = "inza://auth/callback"
    static let scopes = "openid profile offline_access"
    /// The longest an access token is used before it is renewed.
    static let maxTokenLifetime: TimeInterval = 86_400

    /// The server URL the learner typed, checked: http or https, with a host.
    static func serverURL(_ text: String) throws -> URL {
        var t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        while t.hasSuffix("/") { t.removeLast() }
        guard let url = URL(string: t), let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
              let host = url.host, !host.isEmpty else { throw SignInError.badServerURL }
        return url
    }

    /// Reads the server's resource metadata and its issuer's metadata.
    func discover(server: URL) async throws -> ServerAuth {
        let host = server.host ?? server.absoluteString
        let prm = try await json(URLRequest(url: server.appendingPathComponent(".well-known/oauth-protected-resource")), host: host)
        guard let issuer = (prm["authorization_servers"] as? [String])?.first.map({ String($0.trimmingCharacters(in: ["/"])) }),
              let issuerURL = URL(string: issuer) else { throw SignInError.notInzaServer(host) }
        let resource = (prm["resource"] as? String) ?? server.absoluteString
        // The server's own development issuer: its token path on the
        // address the learner typed (the issuer's public URL can name a
        // host this device does not reach, such as localhost).
        if issuerURL.path.hasSuffix("/dev-issuer") {
            return ServerAuth(server: server, resource: resource, issuer: issuer,
                              method: .dev(token: server.appendingPathComponent("dev-issuer/token")))
        }
        let meta = try await issuerMetadata(issuerURL, host: issuerURL.host ?? issuer)
        // RFC 8414 §3.3: the metadata names the issuer it came from, else
        // its sign-in page and token endpoint are not this issuer's.
        let named = (meta["issuer"] as? String).map { String($0.trimmingCharacters(in: ["/"])) }
        guard named == issuer else {
            throw SignInError.issuer("the issuer \(issuer) sent the metadata of \(named ?? "no issuer")")
        }
        guard let token = (meta["token_endpoint"] as? String).flatMap(URL.init(string:)) else {
            throw SignInError.issuer("the issuer \(issuer) names no token endpoint")
        }
        guard let authorize = (meta["authorization_endpoint"] as? String).flatMap(URL.init(string:)) else {
            throw SignInError.issuer("the issuer \(issuer) has no sign-in page")
        }
        return ServerAuth(server: server, resource: resource, issuer: issuer, method: .oauth(authorize: authorize, token: token))
    }

    /// OpenID discovery, else the RFC 8414 location.
    private func issuerMetadata(_ issuer: URL, host: String) async throws -> [String: Any] {
        do {
            return try await json(URLRequest(url: issuer.appendingPathComponent(".well-known/openid-configuration")), host: host)
        } catch SignInError.notInzaServer {
            var c = URLComponents(url: issuer, resolvingAgainstBaseURL: false)!
            c.path = "/.well-known/oauth-authorization-server" + (c.path == "/" ? "" : c.path)
            do {
                return try await json(URLRequest(url: c.url!), host: host)
            } catch SignInError.notInzaServer {
                throw SignInError.issuer("the issuer \(issuer.absoluteString) did not publish its metadata")
            }
        }
    }

    /// A development token for `subject`.
    func devToken(_ endpoint: URL, subject: String) async throws -> Credential {
        var request = URLRequest(url: endpoint)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONSerialization.data(withJSONObject: ["sub": subject])
        let object = try await json(request, host: endpoint.host ?? "")
        return try credential(object, previous: nil, endpoint: nil, clientID: nil)
    }

    /// The browser URL and the secrets to check its answer.
    static func authorization(_ a: ServerAuth, clientID: String) -> AuthorizationRequest? {
        guard case let .oauth(authorize, token) = a.method else { return nil }
        let verifier = randomURLSafe(32)
        let state = randomURLSafe(16)
        var c = URLComponents(url: authorize, resolvingAgainstBaseURL: false)!
        c.queryItems = (c.queryItems ?? []) + [
            URLQueryItem(name: "response_type", value: "code"),
            URLQueryItem(name: "client_id", value: clientID),
            URLQueryItem(name: "redirect_uri", value: redirect),
            URLQueryItem(name: "scope", value: scopes),
            URLQueryItem(name: "state", value: state),
            URLQueryItem(name: "code_challenge", value: challenge(verifier)),
            URLQueryItem(name: "code_challenge_method", value: "S256"),
            URLQueryItem(name: "resource", value: a.resource),
        ]
        return AuthorizationRequest(url: c.url!, state: state, verifier: verifier, redirect: redirect,
                                    clientID: clientID, tokenEndpoint: token)
    }

    /// RFC 7636 §4.2: BASE64URL(SHA256(verifier)), without padding.
    static func challenge(_ verifier: String) -> String {
        base64URL(Data(SHA256.hash(data: Data(verifier.utf8))))
    }

    private static func randomURLSafe(_ bytes: Int) -> String {
        var data = Data(count: bytes)
        _ = data.withUnsafeMutableBytes { SecRandomCopyBytes(kSecRandomDefault, bytes, $0.baseAddress!) }
        return base64URL(data)
    }

    private static func base64URL(_ data: Data) -> String {
        data.base64EncodedString().replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
    }

    /// The code from the browser's callback, checked against the request.
    static func code(from callback: URL, for request: AuthorizationRequest) throws -> String {
        let items = URLComponents(url: callback, resolvingAgainstBaseURL: false)?.queryItems ?? []
        func value(_ name: String) -> String? { items.first { $0.name == name }?.value }
        guard value("state") == request.state else { throw SignInError.stateMismatch }
        if let error = value("error") {
            if error == "access_denied" { throw SignInError.denied(value("error_description") ?? "access denied") }
            throw SignInError.issuer(value("error_description") ?? error)
        }
        guard let code = value("code"), !code.isEmpty else { throw SignInError.issuer("the sign-in page sent no code") }
        return code
    }

    /// Redeems the code for tokens (RFC 6749 §4.1.3, with the verifier).
    func exchange(code: String, for request: AuthorizationRequest) async throws -> Credential {
        let object = try await form(request.tokenEndpoint, [
            "grant_type": "authorization_code", "code": code, "redirect_uri": request.redirect,
            "client_id": request.clientID, "code_verifier": request.verifier,
        ])
        return try credential(object, previous: nil, endpoint: request.tokenEndpoint.absoluteString, clientID: request.clientID)
    }

    /// A new access token from the refresh token. A refused refresh token
    /// means a new sign-in (`expired`).
    func refresh(_ c: Credential) async throws -> Credential {
        guard let refresh = c.refreshToken, let endpoint = c.tokenEndpoint.flatMap(URL.init(string:)), let clientID = c.clientID else {
            throw SignInError.expired
        }
        do {
            let object = try await form(endpoint, ["grant_type": "refresh_token", "refresh_token": refresh, "client_id": clientID])
            return try credential(object, previous: refresh, endpoint: endpoint.absoluteString, clientID: clientID)
        } catch let SignInError.issuer(message) where message.contains("invalid_grant") || message.hasPrefix("HTTP 401") {
            throw SignInError.expired
        }
    }

    /// The account ID of a token (`GET /v1/api/me`).
    func account(server: URL, token: String) async throws -> String {
        var request = URLRequest(url: server.appendingPathComponent("v1/api/me"))
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        let object = try await json(request, host: server.host ?? "", limit: AnswerLimit.server)
        guard let account = object["account"] as? String else { throw SignInError.notInzaServer(server.host ?? "") }
        return account
    }

    // MARK: HTTP

    private func form(_ url: URL, _ fields: [String: String]) async throws -> [String: Any] {
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        request.httpBody = Data(Self.formBody(fields).utf8)
        return try await json(request, host: url.host ?? "")
    }

    /// `application/x-www-form-urlencoded`: every byte but the unreserved
    /// ones percent-encoded, so `+`, `&` and `=` in a value stay data.
    static func formBody(_ fields: [String: String]) -> String {
        let unreserved = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~")
        func encode(_ s: String) -> String { s.addingPercentEncoding(withAllowedCharacters: unreserved) ?? s }
        return fields.sorted { $0.key < $1.key }.map { "\(encode($0.key))=\(encode($0.value))" }.joined(separator: "&")
    }

    /// A JSON object from `request`. No answer: `unreachable`; 404 or not
    /// JSON: `notInzaServer`; an OAuth error: `issuer`.
    /// The answer is read up to `limit` (`AnswerTooLarge`): the issuer's
    /// metadata and tokens 1 MiB, an API answer 16 MiB.
    private func json(_ request: URLRequest, host: String, limit: AnswerLimit.Limit = AnswerLimit.issuer) async throws -> [String: Any] {
        var request = request
        request.timeoutInterval = 15
        let data: Data
        let response: URLResponse?
        do {
            (data, response) = try await LimitedRead.data(session, request, limit: limit)
        } catch let error as URLError {
            switch error.code {
            case .appTransportSecurityRequiresSecureConnection: throw SignInError.insecureServer
            case .cancelled: throw CancellationError()
            default: throw SignInError.unreachable(host)
            }
        }
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        if (200..<300).contains(status), let object { return object }
        if let error = object?["error"] as? String {
            let description = (object?["error_description"] as? String).map { " (\($0))" } ?? ""
            throw SignInError.issuer(error + description)
        }
        if status == 404 || object == nil && (200..<300).contains(status) { throw SignInError.notInzaServer(host) }
        throw SignInError.issuer("HTTP \(status) from \(host)")
    }

    private func credential(_ o: [String: Any], previous: String?, endpoint: String?, clientID: String?) throws -> Credential {
        guard let token = o["access_token"] as? String, !token.isEmpty else { throw SignInError.issuer("no access token in the answer") }
        // The issuer's word, kept to 0 s ... 1 day: a negative or infinite
        // value made an expiry the keychain write cannot encode, and a
        // huge one would never renew the token before the server refuses it.
        let ttl = min(max((o["expires_in"] as? Double) ?? 3600, 0), Self.maxTokenLifetime)
        return Credential(accessToken: token, expires: Date().addingTimeInterval(ttl),
                          refreshToken: (o["refresh_token"] as? String) ?? previous, tokenEndpoint: endpoint, clientID: clientID)
    }
}

/// A finished sign-in, not saved yet.
struct SignIn: Sendable {
    var server: URL
    var account: String
    var method: SignInMethod
    var credential: Credential

    var key: String { SyncSettings.key(server: server.absoluteString, account: account) }
}
