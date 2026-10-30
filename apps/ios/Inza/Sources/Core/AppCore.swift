// The one account store of this device (the Rust core through inza-ffi).
// Every store call blocks, so all of them run in order on one background
// queue; the UI awaits them.

import Foundation
import InzaCardView

final class AppCore: @unchecked Sendable {
    static let shared = AppCore(url: AppCore.databaseURL)

    /// The database file of this store.
    let url: URL

    init(url: URL) {
        self.url = url
    }

    private let queue = DispatchQueue(label: "app.inza.core", qos: .userInitiated)
    private var opened: AccountStore?
    private var openError: Error?

    /// Application Support/Inza/account.sqlite
    static var databaseURL: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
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

    private func store() throws -> AccountStore {
        if let opened { return opened }
        if let openError { throw openError }
        do {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            let store = try AccountStore.open(path: url.path)
            opened = store
            return store
        } catch {
            openError = error
            throw error
        }
    }

    /// Closes the store and deletes its database: this device then holds an
    /// empty account.
    func reset() async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            queue.async {
                self.opened = nil
                self.openError = nil
                continuation.resume(with: Result {
                    for suffix in ["", "-wal", "-shm"] {
                        let file = URL(fileURLWithPath: self.url.path + suffix)
                        if FileManager.default.fileExists(atPath: file.path) { try FileManager.default.removeItem(at: file) }
                    }
                })
            }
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

    // MARK: Typed helpers

    func decks() async throws -> [DeckInfo] {
        try await call("decks")
    }

    /// `inza_core::DeckCounts`: a deck's queue counts, answers today and size.
    struct DeckCounts: Decodable, Equatable {
        var counts: DueCounts
        var reviewsToday: Int
        var totalCards: Int
    }

    /// The counts of every live deck, by deck ID, in one call.
    func deckCounts() async throws -> [String: DeckCounts] {
        struct Entry: Decodable {
            var deckId: String
            var counts: DueCounts
            var reviewsToday: Int
            var totalCards: Int
        }
        let entries: [Entry] = try await call("deck_counts")
        return Dictionary(entries.map {
            ($0.deckId, DeckCounts(counts: $0.counts, reviewsToday: $0.reviewsToday, totalCards: $0.totalCards))
        }, uniquingKeysWith: { a, _ in a })
    }

    /// One page of a search.
    func search(_ query: SearchQuery) async throws -> SearchPage {
        let json = String(decoding: try JSONEncoder().encode(["query": query]), as: UTF8.self)
        let out = try await run { try $0.call(op: "search", argsJson: json) }
        return try Self.decode(SearchPage.self, out)
    }

    func queue(decks: [String]) async throws -> StudyQueue {
        let filter = try Self.json(["decks": decks, "tags": [String]()])
        let json = try await run { try $0.studyQueue(filterJson: filter) }
        return try Self.decode(StudyQueue.self, json)
    }

    func show(card: String, back: Bool) async throws -> ShownCard {
        let json = try await run { try $0.renderCard(cardId: card, back: back) }
        return try Self.decode(ShownCard.self, json)
    }

    func previewAnswers(card: String) async throws -> AllAnswers {
        let json = try await run { try $0.previewAnswers(cardId: card) }
        return try Self.decode(AllAnswers.self, json)
    }

    func answer(card: String, grade: Int, durationMs: Int, decks: [String]) async throws -> AnswerResult {
        let filter = try Self.json(["decks": decks, "tags": [String]()])
        let json = try await run {
            try $0.answer(cardId: card, grade: UInt8(grade), durationMs: UInt32(max(0, durationMs)), filterJson: filter)
        }
        return try Self.decode(AnswerResult.self, json)
    }

    /// Stats for `decks` (empty: every deck), with a forecast of `days`.
    func stats(decks: [String], days: Int = 30) async throws -> Stats {
        try await call("stats", ["filter": ["decks": decks], "days": days])
    }

    /// The preset a deck uses.
    func preset(deck: String) async throws -> Preset {
        Preset(raw: try await call("deck_preset", ["id": deck], as: JSONValue.self))
    }

    func setPreset(_ preset: Preset) async throws {
        try await perform("set_preset", ["preset": preset.raw])
    }

    /// Gives `deck` options of its own: a copy of `preset` named after the
    /// deck, with the ID `deck-<deck ID>` (an ID has no `:`, DECK §5).
    /// Returns the new preset ID.
    func separatePreset(_ preset: Preset, for deck: DeckInfo) async throws -> String {
        var p = preset
        let id = "deck-\(deck.id)"
        p.raw["id"] = .string(id)
        p.name = deck.title
        try await setPreset(p)
        try await perform("edit_deck", ["id": deck.id, "edit": ["preset": id]])
        return id
    }

    /// Trains FSRS parameters for a preset from its review history on this
    /// device. The core keeps them only when log loss improves.
    func optimize(preset: String) async throws -> OptimizeReport {
        try await call("optimize", ["preset": preset])
    }

    func undoLabel() async -> String? {
        try? await call("undo_label", as: String?.self)
    }

    func undo() async throws -> String {
        try await run { try $0.undo() }
    }

    func media(sha256: String) async -> Data? {
        try? await run { try $0.getMedia(sha256: sha256) }
    }

    func userSettings() async throws -> UserSettings {
        UserSettings(raw: try await call("user_settings", as: JSONValue.self))
    }

    func setUserSettings(_ settings: UserSettings) async throws {
        try await perform("set_user_settings", ["settings": settings.raw])
    }
}

/// A learner-facing message for a core error. Deck format errors list each
/// problem with its file and fix.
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
    return message
}

/// The account database could not be written.
enum StoreError: LocalizedError, Equatable {
    /// Another connection holds the lock.
    case busy
    /// No space left on the device.
    case full

    var errorDescription: String? {
        switch self {
        case .busy: "The account database is busy. Nothing was changed. Try again."
        case .full: "This device is out of storage. Nothing was changed. Free some space and try again."
        }
    }
}
