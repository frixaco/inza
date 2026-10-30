// Where and as whom this device syncs: the server and account in user
// defaults, the credential in the keychain.

import Foundation

/// The sync settings: the server and account in user defaults, the
/// credential in the keychain. Also which account the local database
/// belongs to, so one device never syncs one account's data into another.
final class SyncSettings: @unchecked Sendable {
    static let standard = SyncSettings(defaults: .standard, keychain: Keychain(service: "app.inza.ios.sync"))

    let defaults: UserDefaults
    let keychain: Keychain

    init(defaults: UserDefaults, keychain: Keychain) {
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

    /// Earlier builds had only the dev issuer.
    var method: SignInMethod {
        get { defaults.string(forKey: "sync.method").flatMap(SignInMethod.init(rawValue:)) ?? .dev }
        set { defaults.set(newValue.rawValue, forKey: "sync.method") }
    }

    var credential: Credential? {
        get {
            dropLegacyToken()
            return keychain.data("token").flatMap { try? JSONDecoder().decode(Credential.self, from: $0) }
        }
        set {
            dropLegacyToken()
            keychain.set(newValue.flatMap { try? JSONEncoder().encode($0) }, for: "token")
        }
    }

    /// Earlier builds kept the token in user defaults: remove it.
    private func dropLegacyToken() {
        guard defaults.object(forKey: "sync.token") != nil || defaults.object(forKey: "sync.tokenExpires") != nil else { return }
        defaults.removeObject(forKey: "sync.token")
        defaults.removeObject(forKey: "sync.tokenExpires")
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
