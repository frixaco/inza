// The one account store of this device (the Rust core through inza-ffi).
// Every store call blocks, so all of them run in order on one background
// queue; the UI awaits them. Sync and media transfers wait on the network,
// so they run on a second connection to the same database (`transfers`),
// with its own queue: a slow or stuck server never holds up study.

import Foundation
import InzaCardView

final class AppCore: @unchecked Sendable {
    static let shared = AppCore(url: AppCore.databaseURL)

    /// The database file of this store.
    let url: URL

    /// The connection for sync and media transfers (nil on that
    /// connection itself). It writes only what sync pulls and media
    /// blobs, never an undoable change, so undo on the main connection
    /// still takes back the learner's own last change.
    private let network: AppCore?

    init(url: URL) {
        self.url = url
        network = AppCore(connectionTo: url)
    }

    private init(connectionTo url: URL) {
        self.url = url
        network = nil
    }

    /// Where sync and media transfers run.
    var transfers: AppCore { network ?? self }

    private let queue = DispatchQueue(label: "app.inza.core", qos: .userInitiated)
    private var opened: AccountStore?

    /// Application Support/Inza/account.sqlite; in the unit tests' host
    /// app a database of its own in the temporary folder (the app's own
    /// one holds the account of the last UI test).
    static var databaseURL: URL {
        let base = TestHost.isActive
            ? FileManager.default.temporaryDirectory.appendingPathComponent("TestHost", isDirectory: true)
            : FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("Inza", isDirectory: true).appendingPathComponent("account.sqlite")
    }

    /// Posted on the main queue after anything that changes decks or cards
    /// (an import, a sync that pulled events, an undo).
    static let didChange = Notification.Name("InzaCoreDidChange")

    /// After a local change: tells the screens, and syncs after the
    /// debounce (SYNC §8.7).
    @MainActor static func localChange() {
        NotificationCenter.default.post(name: didChange, object: nil)
        SyncController.shared.syncSoon()
    }

    /// The open store. A failed open is tried again at the next call: the
    /// cause can pass (the device was still locked after a restart, the
    /// disk was full). The two connections can open a new database at
    /// once; the one that finds it locked waits up to 5 s.
    private func store() throws -> AccountStore {
        if let opened { return opened }
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let end = Date().addingTimeInterval(5)
        while true {
            do {
                let store = try AccountStore.open(path: url.path)
                opened = store
                return store
            } catch let InzaError.Failed(_, message, _) where message.contains("database is locked") && Date() < end {
                Thread.sleep(forTimeInterval: 0.05)
            }
        }
    }

    /// Closes the store and deletes its database: this device then holds an
    /// empty account.
    func reset() async throws {
        try await network?.close()
        try await onQueue {
            self.opened = nil
            for file in self.files where FileManager.default.fileExists(atPath: file.path) {
                try FileManager.default.removeItem(at: file)
            }
        }
    }

    /// A damaged database (`StoreError.damaged`): closes it and moves it
    /// with its -wal and -shm files to `account-damaged-<time>.sqlite`
    /// beside it, so nothing in it is lost. The next call opens an empty
    /// account; a sync brings back what this device synced. Returns the
    /// new name of the database file.
    @discardableResult
    func moveAside(now: Date = Date()) async throws -> URL {
        try await network?.close()
        let stamp = Int(now.timeIntervalSince1970)
        let base = url.deletingPathExtension().lastPathComponent
        let target = url.deletingLastPathComponent().appendingPathComponent("\(base)-damaged-\(stamp).\(url.pathExtension)")
        try await onQueue {
            self.opened = nil
            for (file, suffix) in zip(self.files, ["", "-wal", "-shm"]) where FileManager.default.fileExists(atPath: file.path) {
                try FileManager.default.moveItem(at: file, to: URL(fileURLWithPath: target.path + suffix))
            }
        }
        return target
    }

    /// Drops the connection; the next call opens it again.
    private func close() async throws {
        try await onQueue { self.opened = nil }
    }

    /// The database file and its -wal and -shm files.
    private var files: [URL] {
        ["", "-wal", "-shm"].map { URL(fileURLWithPath: url.path + $0) }
    }

    private func onQueue(_ body: @escaping @Sendable () throws -> Void) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            queue.async { continuation.resume(with: Result { try body() }) }
        }
    }

    /// Runs `body` on the core queue. A SQLite failure because the
    /// database is locked or the disk is full becomes a `StoreError`.
    func run<T: Sendable>(_ body: @escaping @Sendable (AccountStore) throws -> T) async throws -> T {
        try await withCheckedThrowingContinuation { continuation in
            queue.async {
                continuation.resume(with: Result { try body(try self.store()) }.mapError(self.storeError))
            }
        }
    }

    /// Free bytes on the volume of the database, if known.
    var freeSpace: Int? {
        let dir = url.deletingLastPathComponent()
        let v = try? dir.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey, .volumeAvailableCapacityKey])
        return v?.volumeAvailableCapacityForImportantUsage.map(Int.init) ?? v?.volumeAvailableCapacity
    }

    /// A SQLite write fails as SQLITE_FULL when the disk is full; the core
    /// can then report its own failed rollback instead. So any SQLite
    /// failure with less than 20 MB free counts as a full disk. The core
    /// may wrap the SQLite message (`sync: sqlite: …`).
    private func storeError(_ error: Error) -> Error {
        guard case let InzaError.Failed(_, message, _) = error, message.contains("sqlite:") else { return error }
        if message.contains("file is not a database") || message.contains("database disk image is malformed") { return StoreError.damaged }
        if message.contains("database is locked") || message.contains("database table is locked") { return StoreError.busy }
        if message.contains("disk is full") || (freeSpace ?? .max) < 20_000_000 { return StoreError.full }
        return error
    }

    /// Runs `body` on the core queue without a store (prepare an import).
    func detached<T: Sendable>(_ body: @escaping @Sendable () throws -> T) async throws -> T {
        try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                continuation.resume(with: Result { try body() })
            }
        }
    }

    /// `AccountStore.call` with JSON arguments, decoded as `T`. Arguments
    /// may hold `JSONValue`s (notes, presets). A `JSONValue` result keeps
    /// the core's snake_case keys.
    func call<T: Decodable & Sendable>(_ op: String, _ args: [String: any Sendable] = [:], as type: T.Type = T.self) async throws -> T {
        let argsJSON = try Self.json(args)
        let out = try await run { try $0.call(op: op, argsJson: argsJSON) }
        let decoder = T.self == JSONValue.self ? JSONDecoder() : Card.decoder()
        return try decoder.decode(T.self, from: Data(out.utf8))
    }

    /// `AccountStore.call` for operations whose result the app ignores.
    func perform(_ op: String, _ args: [String: any Sendable] = [:]) async throws {
        let argsJSON = try Self.json(args)
        _ = try await run { try $0.call(op: op, argsJson: argsJSON) }
    }

    static func json(_ value: Any) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: foundation(value), options: [.sortedKeys]), as: UTF8.self)
    }

    /// `value` with every `JSONValue` inside it as Foundation objects.
    private static func foundation(_ value: Any) -> Any {
        switch value {
        case let v as JSONValue:
            switch v {
            case .null: return NSNull()
            case let .bool(b): return b
            case let .number(n): return n.rounded() == n && abs(n) < 1e15 ? Int64(n) as Any : n
            case let .string(s): return s
            case let .array(a): return a.map(foundation)
            case let .object(o): return o.mapValues(foundation)
            }
        case let d as [String: Any]: return d.mapValues(foundation)
        case let a as [Any]: return a.map(foundation)
        case Optional<Any>.none: return NSNull()
        default: return value
        }
    }

    static func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        try Card.decoder().decode(T.self, from: Data(json.utf8))
    }
}

/// A learner-facing message for a core error, as a sentence. Deck format
/// errors list each problem with its file and fix.
func describe(_ error: Error) -> String {
    guard case let InzaError.Failed(kind, message, json) = error else { return error.localizedDescription }
    if kind == "deck",
       let object = try? JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any],
       let problems = object["problems"] as? [[String: Any]], !problems.isEmpty {
        let lines = problems.prefix(12).map { p -> String in
            let place = [p["file"], p["note_id"], p["field"]].compactMap { $0 as? String }.filter { !$0.isEmpty }.joined(separator: " · ")
            var text = (p["message"] as? String) ?? "\(p)"
            if let fix = p["fix"] as? String { text += " Fix: \(fix)" }
            return place.isEmpty ? "• \(text)" : "• \(place): \(text)"
        }
        let more = problems.count > 12 ? "\n… and \(problems.count - 12) more" : ""
        return "The package has \(problems.count) problem\(problems.count == 1 ? "" : "s"). Nothing was imported.\n\n" + lines.joined(separator: "\n") + more
    }
    // The core's message as a sentence, without its kind ("invalid: …").
    let text = message.hasPrefix("invalid: ") ? String(message.dropFirst(9)) : message
    guard let first = text.first else { return text }
    let sentence = first.uppercased() + text.dropFirst()
    return ".?!".contains(sentence.last!) ? sentence : sentence + "."
}

/// The account database could not be written.
enum StoreError: LocalizedError, Equatable {
    /// Another connection holds the lock.
    case busy
    /// No space left on the device.
    case full
    /// The database file is damaged or is not a database.
    case damaged

    var errorDescription: String? {
        switch self {
        case .busy: "The account database is busy. Nothing was changed. Try again."
        case .full: "This device is out of storage. Nothing was changed. Free some space and try again."
        case .damaged: "The account database on this device is damaged. Start over moves it aside, keeps it, and opens an empty account; syncing brings back what this device synced. Changes that were not synced stay in the moved file."
        }
    }
}
