// Sign-in (ABOUT, Auth): the errors a learner sees, discovery through the
// server's resource metadata, and OAuth with PKCE up to and after the
// browser handoff. The issuer and the browser are fakes.

import CryptoKit
import XCTest
@testable import Inza

/// A browser that records the URL it was given and answers with
/// `answer(url)`.
@MainActor
final class FakeBrowser: BrowserSignIn {
    private(set) var opened: [URL] = []
    var answer: (URL) throws -> URL = { _ in throw SignInError.cancelled }

    func open(_ url: URL, callbackScheme: String) async throws -> URL {
        XCTAssertEqual(callbackScheme, "inza")
        opened.append(url)
        return try answer(url)
    }
}

@MainActor
final class SignInTests: XCTestCase {
    private var dir: URL!
    private var settings: SyncSettings!
    private var browser: FakeBrowser!
    private var controller: SyncController!

    private let server = "https://inza.example.com"
    private let issuer = "https://auth.example.com"

    override func setUp() async throws {
        dir = try temporaryDirectory()
        settings = isolatedSettings()
        StubProtocol.reset()
        browser = FakeBrowser()
        controller = SyncController(core: makeCore(in: dir), settings: settings, configuration: StubProtocol.configuration())
        controller.browser = browser
        controller.clientID = "client_123"
    }

    override func tearDown() async throws {
        controller = nil
        settings.destroy()
        StubProtocol.reset()
        try? FileManager.default.removeItem(at: dir)
    }

    /// An Inza server whose issuer has a sign-in page, and its token
    /// endpoint; `token` answers the token requests.
    private func oauthServer(token: @escaping (URLRequest) throws -> StubProtocol.Response) {
        let server = server, issuer = issuer
        StubProtocol.handler = { r in
            switch r.url?.absoluteString {
            case "\(server)/.well-known/oauth-protected-resource":
                return .json(["resource": server, "authorization_servers": [issuer]])
            case "\(issuer)/.well-known/openid-configuration":
                return .json(["issuer": issuer, "authorization_endpoint": "\(issuer)/oauth2/authorize",
                              "token_endpoint": "\(issuer)/oauth2/token"])
            case "\(issuer)/oauth2/token": return try token(r)
            case "\(server)/v1/api/me":
                guard r.bearer == "access-1" || r.bearer == "access-2" else { return .json([:], status: 401) }
                return .json(["account": "user_01"])
            default: return .json([:], status: 404)
            }
        }
    }

    private func signInError(server: String, account: String? = nil) async -> Error? {
        do {
            _ = try await controller.authenticate(server: server, account: account)
            return nil
        } catch {
            return error
        }
    }

    // MARK: Errors

    func testServerAddressNeedsAScheme() async {
        for text in ["localhost:18480", "inza.example.com", "ftp://inza.example.com", "https://", ""] {
            let error = await signInError(server: text)
            XCTAssertEqual(error as? SignInError, .badServerURL, text)
        }
        XCTAssertEqual(try Auth.serverURL(" https://inza.example.com/ ").absoluteString, "https://inza.example.com")
        XCTAssertTrue(StubProtocol.requests.isEmpty, "a bad address sends nothing")
    }

    func testUnreachableServerNamesTheHost() async {
        StubProtocol.handler = { _ in throw URLError(.cannotConnectToHost) }
        let error = await signInError(server: "http://localhost:18499", account: "me")
        XCTAssertEqual(error as? SignInError, .unreachable("localhost"))
        XCTAssertEqual(describe(error!), "Could not reach localhost. Check the address and the connection, then try again.")
    }

    func testOtherServerIsNotAnInzaServer() async {
        StubProtocol.handler = { _ in StubProtocol.Response(status: 404, headers: ["Content-Type": "text/html"], body: Data("<h1>Not found</h1>".utf8)) }
        let error = await signInError(server: server)
        XCTAssertEqual(error as? SignInError, .notInzaServer("inza.example.com"))
    }

    /// A development server: the account name is needed, and the token
    /// comes from the server's own path (not the issuer's public URL).
    func testDevelopmentServerNeedsAnAccountName() async throws {
        StubProtocol.handler = { r in
            switch r.url?.absoluteString {
            case "http://192.168.1.5:18480/.well-known/oauth-protected-resource":
                return .json(["resource": "http://localhost:18480", "authorization_servers": ["http://localhost:18480/dev-issuer"]])
            case "http://192.168.1.5:18480/dev-issuer/token":
                let sub = (try? JSONSerialization.jsonObject(with: r.httpBody ?? Data()) as? [String: String])?["sub"]
                return .json(["access_token": "dev-\(sub ?? "")", "expires_in": 3600])
            case "http://192.168.1.5:18480/v1/api/me": return .json(["account": "me"])
            default: return .json([:], status: 404)
            }
        }
        let error = await signInError(server: "http://192.168.1.5:18480", account: "  ")
        XCTAssertEqual(error as? SignInError, .needsAccountName)
        let s = try await controller.authenticate(server: "http://192.168.1.5:18480", account: " me ")
        XCTAssertEqual(s.method, .dev)
        XCTAssertEqual(s.credential.accessToken, "dev-me")
        XCTAssertEqual(s.account, "me")
        XCTAssertTrue(browser.opened.isEmpty)
    }

    /// RFC 8414 §3.3 (and OpenID Discovery §4.3): the metadata must name
    /// the issuer it was read from. Metadata that names another issuer
    /// (a mix-up, or a hostile host) sends the learner to its sign-in page
    /// and the code to its token endpoint; the app now stops before the
    /// browser opens. A trailing slash is the same issuer.
    func testIssuerMetadataForAnotherIssuerIsRefused() async throws {
        let server = server, issuer = issuer
        var named = "https://evil.example.com"
        StubProtocol.handler = { r in
            switch r.url?.absoluteString {
            case "\(server)/.well-known/oauth-protected-resource":
                return .json(["resource": server, "authorization_servers": [issuer]])
            case "\(issuer)/.well-known/openid-configuration":
                return .json(["issuer": named, "authorization_endpoint": "https://evil.example.com/authorize",
                              "token_endpoint": "https://evil.example.com/token"])
            default: return .json([:], status: 404)
            }
        }
        let error = await signInError(server: server)
        XCTAssertEqual(error as? SignInError, .issuer("the issuer \(issuer) sent the metadata of https://evil.example.com"))
        XCTAssertTrue(browser.opened.isEmpty)
        named = issuer + "/"
        _ = await signInError(server: server)
        XCTAssertEqual(browser.opened.count, 1)
    }

    func testBuildWithoutClientIDDoesNotOpenTheBrowser() async {
        oauthServer { _ in .json([:], status: 500) }
        controller.clientID = nil
        let error = await signInError(server: server)
        XCTAssertEqual(error as? SignInError, .noClientID(issuer))
        XCTAssertTrue(browser.opened.isEmpty)
    }

    // MARK: PKCE

    /// RFC 7636 Appendix B.
    func testChallengeIsS256OfTheVerifier() {
        XCTAssertEqual(Auth.challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")
    }

    /// The browser gets the issuer's sign-in page with PKCE, a state, the
    /// app's redirect and the server as the resource.
    func testBrowserHandoff() async throws {
        oauthServer { _ in .json([:], status: 500) }
        _ = await signInError(server: server)
        let url = try XCTUnwrap(browser.opened.first)
        let c = try XCTUnwrap(URLComponents(url: url, resolvingAgainstBaseURL: false))
        XCTAssertEqual("\(c.scheme!)://\(c.host!)\(c.path)", "\(issuer)/oauth2/authorize")
        let q = Dictionary(uniqueKeysWithValues: (c.queryItems ?? []).map { ($0.name, $0.value ?? "") })
        XCTAssertEqual(q["response_type"], "code")
        XCTAssertEqual(q["client_id"], "client_123")
        XCTAssertEqual(q["redirect_uri"], "inza://auth/callback")
        XCTAssertEqual(q["code_challenge_method"], "S256")
        XCTAssertEqual(q["resource"], server)
        XCTAssertEqual(q["scope"], "openid profile offline_access")
        XCTAssertEqual(q["code_challenge"]?.count, 43)
        XCTAssertGreaterThanOrEqual(q["state"]?.count ?? 0, 16)
        XCTAssertEqual(browser.opened.count, 1)
    }

    /// The callback's code is redeemed with the verifier whose challenge
    /// went to the browser; the refresh token is kept.
    func testCallbackIsRedeemedWithTheVerifier() async throws {
        var form: [String: String] = [:]
        oauthServer { r in
            form = r.formFields
            return .json(["access_token": "access-1", "refresh_token": "refresh-1", "expires_in": 300])
        }
        browser.answer = { url in
            let state = URLComponents(url: url, resolvingAgainstBaseURL: false)!.queryItems!.first { $0.name == "state" }!.value!
            return URL(string: "inza://auth/callback?code=abc%2B1&state=\(state)")!
        }
        let s = try await controller.authenticate(server: server, account: nil)
        XCTAssertEqual(s.method, .oauth)
        XCTAssertEqual(s.account, "user_01")
        XCTAssertEqual(s.credential.refreshToken, "refresh-1")
        XCTAssertEqual(s.credential.tokenEndpoint, "\(issuer)/oauth2/token")

        XCTAssertEqual(form["grant_type"], "authorization_code")
        XCTAssertEqual(form["code"], "abc+1", "the code goes back as the issuer sent it")
        XCTAssertEqual(form["client_id"], "client_123")
        XCTAssertEqual(form["redirect_uri"], "inza://auth/callback")
        let sent = URLComponents(url: browser.opened[0], resolvingAgainstBaseURL: false)!.queryItems!.first { $0.name == "code_challenge" }!.value
        XCTAssertEqual(Auth.challenge(form["code_verifier"] ?? ""), sent)
    }

    func testCallbackWithAnotherStateIsRefused() async {
        oauthServer { _ in .json(["access_token": "access-1"]) }
        browser.answer = { _ in URL(string: "inza://auth/callback?code=abc&state=forged")! }
        let error = await signInError(server: server)
        XCTAssertEqual(error as? SignInError, .stateMismatch)
        XCTAssertFalse(StubProtocol.requests.contains { $0.url?.path == "/oauth2/token" }, "a forged code is never redeemed")
    }

    func testDeniedAndCancelledSignIn() async {
        oauthServer { _ in .json(["access_token": "access-1"]) }
        browser.answer = { url in
            let state = URLComponents(url: url, resolvingAgainstBaseURL: false)!.queryItems!.first { $0.name == "state" }!.value!
            return URL(string: "inza://auth/callback?error=access_denied&error_description=Not%20allowed&state=\(state)")!
        }
        let denied = await signInError(server: server)
        XCTAssertEqual(denied as? SignInError, .denied("Not allowed"))
        browser.answer = { _ in throw SignInError.cancelled }
        let cancelled = await signInError(server: server)
        XCTAssertEqual(cancelled as? SignInError, .cancelled)
    }

    // MARK: Refresh

    /// The issuer's metadata and token answers are read up to 1 MiB; a
    /// larger one (sent or declared) fails the sign-in or the sync with a
    /// sentence. (Where the read stops: SyncControllerTests, same reader.)
    func testIssuerAnswerOver1MiBStopsTheRead() async throws {
        let server = server, issuer = issuer
        let sentence = "The sign-in server sent an answer larger than 1 MiB. Inza stopped reading it."
        StubProtocol.handler = { r in
            switch r.url?.absoluteString {
            case "\(server)/.well-known/oauth-protected-resource":
                return .json(["resource": server, "authorization_servers": [issuer]])
            default: return .large(64 << 20, declared: false)
            }
        }
        let error = await signInError(server: server)
        XCTAssertEqual(error?.localizedDescription, sentence)

        // A token answer during a sync: the sync fails with the sentence.
        StubProtocol.reset()
        StubProtocol.handler = { _ in .large(64 << 20, declared: true) }
        settings.serverURL = server
        settings.account = "user_01"
        settings.method = .oauth
        settings.credential = Credential(accessToken: "access-1", expires: Date().addingTimeInterval(-10), refreshToken: "refresh-1",
                                         tokenEndpoint: "\(issuer)/oauth2/token", clientID: "client_123")
        controller.sleep = { _ in try await Task.sleep(for: .seconds(3600)) }
        do {
            try await controller.sync()
            XCTFail("synced")
        } catch {
            XCTAssertEqual(error.localizedDescription, sentence)
        }
        XCTAssertEqual(settings.lastResult, "Failed: \(sentence)")
    }

    /// An expired OAuth token is renewed with the refresh token before
    /// the sync.
    func testExpiredTokenIsRefreshed() async throws {
        var form: [String: String] = [:]
        oauthServer { r in
            form = r.formFields
            return .json(["access_token": "access-2", "expires_in": 300])
        }
        settings.serverURL = server
        settings.account = "user_01"
        settings.method = .oauth
        settings.credential = Credential(accessToken: "access-1", expires: Date().addingTimeInterval(-10), refreshToken: "refresh-1",
                                         tokenEndpoint: "\(issuer)/oauth2/token", clientID: "client_123")
        let t = await controller.transport()
        XCTAssertNotNil(t)
        XCTAssertEqual(form, ["grant_type": "refresh_token", "refresh_token": "refresh-1", "client_id": "client_123"])
        XCTAssertEqual(settings.credential?.accessToken, "access-2")
        XCTAssertEqual(settings.credential?.refreshToken, "refresh-1", "an answer without a new refresh token keeps the old one")
    }

    /// A refused refresh token ends the sign-in: sync asks to sign in
    /// again and does not retry.
    func testRefusedRefreshTokenAsksForANewSignIn() async throws {
        oauthServer { _ in .json(["error": "invalid_grant"], status: 400) }
        settings.serverURL = server
        settings.account = "user_01"
        settings.method = .oauth
        settings.credential = Credential(accessToken: "access-1", expires: Date().addingTimeInterval(-10), refreshToken: "refresh-1",
                                         tokenEndpoint: "\(issuer)/oauth2/token", clientID: "client_123")
        do {
            try await controller.sync()
            XCTFail("synced without a token")
        } catch {
            XCTAssertEqual(error as? SignInError, .expired)
        }
        XCTAssertNil(controller.retryWait)
    }

    /// A keychain that refuses every write and has nothing to read
    /// (full, or locked).
    private struct RefusingKeychain: SecretStore {
        func data(_ account: String) -> Data? { nil }
        func set(_ data: Data?, for account: String) -> Bool { false }
    }

    /// The keychain refuses to store the renewed credential. Each renewal
    /// gives a new refresh token and the old one stops working, so the
    /// app keeps the new one and the next renewal uses it.
    func testRenewedTokenSurvivesARefusingKeychain() async throws {
        var sent: [String] = []
        oauthServer { r in
            let refresh = r.formFields["refresh_token"] ?? ""
            sent.append(refresh)
            let next = refresh == "refresh-1" ? 2 : 3
            return .json(["access_token": "access-\(next)", "refresh_token": "refresh-\(next)", "expires_in": 0])
        }
        let id = "inza-test-\(UUID().uuidString)"
        let settings = SyncSettings(defaults: UserDefaults(suiteName: id)!, keychain: RefusingKeychain())
        defer { settings.destroy() }
        let controller = SyncController(core: makeCore(in: dir), settings: settings, configuration: StubProtocol.configuration())
        settings.serverURL = server
        settings.account = "user_01"
        settings.method = .oauth
        settings.credential = Credential(accessToken: "access-1", expires: Date().addingTimeInterval(-10), refreshToken: "refresh-1",
                                         tokenEndpoint: "\(issuer)/oauth2/token", clientID: "client_123")
        _ = await controller.transport()
        _ = await controller.transport()
        XCTAssertEqual(sent, ["refresh-1", "refresh-2"])
        XCTAssertEqual(settings.credential?.accessToken, "access-3")
    }

    /// The issuer names any `expires_in` it likes. A negative or infinite
    /// one made an expiry date that cannot be encoded, so the keychain
    /// write deleted the sign-in instead (signed out at the next launch);
    /// a huge one never renewed the token before the server refused it.
    func testHostileExpiresInKeepsTheSignIn() async throws {
        for (ttl, expect) in [("-1e400", 0.0), ("-5", 0), ("1e300", 86_400.0), ("\"soon\"", 3600)] {
            oauthServer { _ in
                StubProtocol.Response(body: Data(#"{"access_token":"access-2","refresh_token":"refresh-2","expires_in":\#(ttl)}"#.utf8))
            }
            settings.serverURL = server
            settings.account = "user_01"
            settings.method = .oauth
            settings.credential = Credential(accessToken: "access-1", expires: Date().addingTimeInterval(-10), refreshToken: "refresh-1",
                                             tokenEndpoint: "\(issuer)/oauth2/token", clientID: "client_123")
            let t = await controller.transport()
            XCTAssertNotNil(t, ttl)
            // What a relaunch reads: the keychain, not this process's copy.
            let stored = SyncSettings(defaults: settings.defaults, keychain: settings.keychain).credential
            XCTAssertEqual(stored?.refreshToken, "refresh-2", "expires_in \(ttl)")
            let left = (stored?.expires.timeIntervalSinceNow ?? -1)
            XCTAssertEqual(left, expect, accuracy: 5, "expires_in \(ttl)")
        }
    }

    func testFormBodyKeepsReservedCharacters() {
        XCTAssertEqual(Auth.formBody(["b": "x+y&z=1", "a": "a b/c"]), "a=a%20b%2Fc&b=x%2By%26z%3D1")
    }
}
