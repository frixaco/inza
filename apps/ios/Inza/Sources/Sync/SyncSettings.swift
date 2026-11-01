// Where and as whom this device syncs: the server and account in user
// defaults, the credential in the keychain.

import Foundation

/// The sync settings: the server and account in user defaults, the
/// credential in the keychain. Also which account the local database
/// belongs to, so one device never syncs one account's data into another.
final class SyncSettings: @unchecked Sendable {
    /// The app's settings. In the unit tests' host app, settings of its
    /// own, empty at launch: the simulator keeps the app's settings from
    /// earlier UI test runs (a sign-in), and the host must not sync.
    static let standard = TestHost.isActive
        ? SyncSettings(defaults: UserDefaults(suiteName: "app.inza.test-host")!, keychain: Keychain(service: "app.inza.test-host.sync"))
        : SyncSettings(defaults: .standard, keychain: Keychain(service: "app.inza.ios.sync"))

    let defaults: UserDefaults
    let keychain: SecretStore
    /// The credential as last set in this process. A renewed OAuth
    /// credential carries a new refresh token and the old one stops
    /// working; when the keychain refuses the write (or cannot be read
    /// while the phone is locked), this copy keeps sync signed in.
    private var current: Credential?
    private let lock = NSLock()

    init(defaults: UserDefaults, keychain: SecretStore) {
        self.defaults = defaults
        self.keychain = keychain
    }

    var serverURL: String {
        get { defaults.string(forKey: "sync.server") ?? "http://localhost:8080" }
        set { defaults.set(newValue, forKey: "sync.server") }
    }

    /// The account ID: the dev issuer's subject, or the OAuth token's `sub`.
    var account: String? {
        get { defaults.string(forKey: "sync.subject") }
        set { defaults.set(newValue, forKey: "sync.subject") }
    }

    /// Set at sign-in.
    var method: SignInMethod {
        get { defaults.string(forKey: "sync.method").flatMap(SignInMethod.init(rawValue:)) ?? .dev }
        set { defaults.set(newValue.rawValue, forKey: "sync.method") }
    }

    var credential: Credential? {
        get {
            lock.lock()
            defer { lock.unlock() }
            if current == nil { current = keychain.data("token").flatMap { try? JSONDecoder().decode(Credential.self, from: $0) } }
            return current
        }
        set {
            lock.lock()
            defer { lock.unlock() }
            current = newValue
            if !keychain.set(newValue.flatMap { try? JSONEncoder().encode($0) }, for: "token") {
                NSLog("Inza: the keychain refused the sign-in; it is kept until the app quits")
            }
        }
    }

    /// `server account`: one account on one server.
    static func key(server: String, account: String) -> String { "\(server) \(account)" }

    /// The account the database synced with first.
    var boundAccount: String? {
        get { defaults.string(forKey: "sync.boundAccount") }
        set { defaults.set(newValue, forKey: "sync.boundAccount") }
    }

    /// "me on localhost:8080", for a bound account key.
    static func label(_ key: String) -> String {
        let parts = key.split(separator: " ", maxSplits: 1).map(String.init)
        guard parts.count == 2, let url = URL(string: parts[0]), let host = url.host else { return key }
        return "\(parts[1]) on \(host)\(url.port.map { ":\($0)" } ?? "")"
    }

    var lastMedia: String? {
        get { defaults.string(forKey: "sync.lastMedia") }
        set { defaults.set(newValue, forKey: "sync.lastMedia") }
    }

    var lastSync: Date? {
        get { defaults.object(forKey: "sync.last") as? Date }
        set { defaults.set(newValue, forKey: "sync.last") }
    }

    var lastResult: String? {
        get { defaults.string(forKey: "sync.lastResult") }
        set { defaults.set(newValue, forKey: "sync.lastResult") }
    }

    var isSignedIn: Bool { account != nil }

    /// Signs out. The database still belongs to its account.
    func signOut() {
        account = nil
        credential = nil
        defaults.removeObject(forKey: "sync.method")
    }

    /// Signs out and forgets the database's account and the last results
    /// (the database was deleted).
    func forgetDevice() {
        signOut()
        for key in ["sync.boundAccount", "sync.lastMedia", "sync.last", "sync.lastResult"] { defaults.removeObject(forKey: key) }
    }
}
