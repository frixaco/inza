// Generic-password items in the app's keychain, for the sync sign-in.

import Foundation
import Security

/// Where the sign-in secret is kept (the keychain; a failing store in tests).
protocol SecretStore: Sendable {
    func data(_ account: String) -> Data?
    @discardableResult func set(_ data: Data?, for account: String) -> Bool
}

struct Keychain: SecretStore {
    let service: String

    private func query(_ account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
    }

    func data(_ account: String) -> Data? {
        var q = query(account)
        q[kSecReturnData as String] = true
        q[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: AnyObject?
        guard SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess else { return nil }
        return out as? Data
    }

    /// Stores `data` (nil deletes the item). Returns false when the keychain
    /// refused the write.
    @discardableResult
    func set(_ data: Data?, for account: String) -> Bool {
        let q = query(account)
        guard let data else {
            let status = SecItemDelete(q as CFDictionary)
            return status == errSecSuccess || status == errSecItemNotFound
        }
        let update: [String: Any] = [kSecValueData as String: data]
        var status = SecItemUpdate(q as CFDictionary, update as CFDictionary)
        if status == errSecItemNotFound {
            var add = q
            add[kSecValueData as String] = data
            add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            status = SecItemAdd(add as CFDictionary, nil)
        }
        return status == errSecSuccess
    }
}
