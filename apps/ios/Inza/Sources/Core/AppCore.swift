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

    /// Runs `body` on the core queue.
    func run<T: Sendable>(_ body: @escaping @Sendable (AccountStore) throws -> T) async throws -> T {
        try await withCheckedThrowingContinuation { continuation in
            queue.async {
                continuation.resume(with: Result { try body(try self.store()) })
            }
        }
    }

    /// Runs `body` on the core queue without a store (prepare an import).
    func detached<T: Sendable>(_ body: @escaping @Sendable () throws -> T) async throws -> T {
        try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                continuation.resume(with: Result { try body() })
            }
        }
    }

    /// `AccountStore.call` with JSON arguments, decoded as `T`.
    func call<T: Decodable & Sendable>(_ op: String, _ args: [String: any Sendable] = [:], as type: T.Type = T.self) async throws -> T {
        let argsJSON = try Self.json(args)
        let out = try await run { try $0.call(op: op, argsJson: argsJSON) }
        return try Card.decoder().decode(T.self, from: Data(out.utf8))
    }

    /// `AccountStore.call` for operations whose result the app ignores.
    func perform(_ op: String, _ args: [String: any Sendable] = [:]) async throws {
        let argsJSON = try Self.json(args)
        _ = try await run { try $0.call(op: op, argsJson: argsJSON) }
    }

    static func json(_ value: Any) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys]), as: UTF8.self)
    }

    static func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        try Card.decoder().decode(T.self, from: Data(json.utf8))
    }

    // MARK: Typed helpers

    func decks() async throws -> [DeckInfo] {
        try await call("decks")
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
        let json = try await run { try $0.call(op: "user_settings", argsJson: "{}") }
        let raw = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any] ?? [:]
        return UserSettings(raw: raw)
    }

    func setUserSettings(_ settings: UserSettings) async throws {
        let args = try Self.json(["settings": settings.raw])
        _ = try await run { try $0.call(op: "set_user_settings", argsJson: args) }
    }
}

extension UserSettings: @unchecked Sendable {}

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
