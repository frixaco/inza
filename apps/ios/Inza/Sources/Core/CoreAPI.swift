// The operations of the account store, typed. Each is one core call on the
// store queue (`AppCore.run`); screens use these and never build the
// core's JSON arguments themselves. A write here does not notify: the
// caller posts `AppCore.localChange()` when its change is done.

import Foundation
import InzaCardView

extension AppCore {
    // MARK: Decks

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

    func renameDeck(_ id: String, to title: String) async throws {
        try await perform("edit_deck", ["id": id, "edit": ["title": title]])
    }

    /// Takes the deck out of study and counts; `restoreDeck` brings it back.
    func archiveDeck(_ id: String) async throws {
        try await perform("archive_deck", ["id": id])
    }

    func restoreDeck(_ id: String) async throws {
        try await perform("restore_deck", ["id": id])
    }

    /// Archives the deck's answered cards with their history and deletes
    /// the cards never answered.
    func deleteDeck(_ id: String) async throws {
        try await perform("delete_deck", ["id": id])
    }

    /// The archived notes of a deck (`deck_notes` entries as JSON). The
    /// totals of `note_page` with and without archived notes come from the
    /// study index, so a deck with no archived note reads no note.
    func archivedNotes(deck: String) async throws -> [JSONValue] {
        func total(archived: Bool) async throws -> Int? {
            let query: [String: any Sendable] = ["deck": deck, "include_archived": archived, "limit": 1]
            return try await call("note_page", ["query": query], as: JSONValue.self)["total"]?.int
        }
        guard try await total(archived: true) != total(archived: false) else { return [] }
        let all = try await call("deck_notes", ["id": deck, "include_archived": true], as: [JSONValue].self)
        return all.filter { $0["status"]?.string == "archived" }
    }

    /// Writes the deck as a ZIP package with every ID kept to `url`. The
    /// core streams it to the file, media blob by blob, so a large deck is
    /// never whole in memory; on the transfer connection, so a long export
    /// does not hold up study. A failed export leaves no file at `url`.
    func exportZip(deck: String, includePersonal: Bool, to url: URL) async throws {
        let partial = url.appendingPathExtension("partial")
        do {
            try await transfers.run { _ = try $0.exportZipFile(deckId: deck, includePersonal: includePersonal, path: partial.path) }
            try? FileManager.default.removeItem(at: url)
            try FileManager.default.moveItem(at: partial, to: url)
        } catch {
            try? FileManager.default.removeItem(at: partial)
            throw error
        }
    }

    // MARK: Import

    /// Reads and validates a package off the store queue: nothing is
    /// written yet.
    func prepareImport(path: String) async throws -> PreparedPackage {
        try await detached { try Inza.prepareImport(path: path) }
    }

    func previewImport(_ package: PreparedPackage, choices: ImportChoices) async throws -> ImportPreview {
        let json = choices.json
        return try Self.decode(ImportPreview.self, try await run { try $0.previewImport(package: package, choicesJson: json) })
    }

    /// Applies the import in one transaction; returns the deck ID.
    func applyImport(_ package: PreparedPackage, choices: ImportChoices = ImportChoices()) async throws -> String {
        let json = choices.json
        return try Self.decode(ImportReport.self, try await run { try $0.applyImport(package: package, choicesJson: json) }).deckId
    }

    // MARK: Study

    func queue(decks: [String]) async throws -> StudyQueue {
        let filter = try Self.json(["decks": decks, "tags": [String]()])
        let json = try await run { try $0.studyQueue(filterJson: filter) }
        return try Self.decode(StudyQueue.self, json)
    }

    /// The queue for `decks` and the card the core shows next from it, if
    /// any is due, from one queue build.
    func studyNext(decks: [String]) async throws -> StudyNext {
        try await call("study_next", ["filter": ["decks": decks]])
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

    /// What `undo` would take back, if anything.
    func undoLabel() async -> String? {
        try? await call("own_undo_label", as: String?.self)
    }

    /// Undoes this app's last change (`undo_own`); returns its label
    /// (`Answer` for a review). Only changes of the main connection count:
    /// sync and media run on `transfers`. When anything changed the
    /// account after that change, nothing is undone and the error has
    /// the kind `undo_blocked`.
    func undo() async throws -> String {
        try await run { try $0.undoOwn() }
    }

    // MARK: Cards and notes

    /// One page of a search.
    func search(_ query: SearchQuery) async throws -> SearchPage {
        let json = String(decoding: try JSONEncoder().encode(["query": query]), as: UTF8.self)
        return try Self.decode(SearchPage.self, try await run { try $0.call(op: "search", argsJson: json) })
    }

    func suspend(cards: [String], _ suspended: Bool = true) async throws {
        try await perform("suspend", ["cards": cards, "suspended": suspended])
    }

    /// Buries the cards until the next day.
    func bury(cards: [String]) async throws {
        try await perform("bury", ["cards": cards])
    }

    /// SYNC §5.2 `schedule_set`: `spec` is days from today, such as `0`,
    /// `1-7` (a random day in the range) or `5!` (also the interval).
    func setDue(cards: [String], spec: String) async throws {
        try await perform("set_due", ["cards": cards, "spec": spec])
    }

    /// SYNC §5.2 `schedule_set`: new cards take positions from
    /// `spec.start` (0-based) in steps.
    func reposition(cards: [String], _ spec: RepositionSpec) async throws {
        try await perform("reposition", ["cards": cards, "spec": [
            "start": spec.start, "step": spec.step, "randomize": spec.randomize,
            "seed": Int(spec.seed), "shift_existing": spec.shiftExisting,
        ] as [String: any Sendable]])
    }

    /// SYNC §5.2 `schedule_set`: the cards become new again; their review
    /// history stays. `resetCounts` also zeroes the review and lapse counts.
    func forget(cards: [String], resetCounts: Bool) async throws {
        try await perform("forget", ["cards": cards, "reset_counts": resetCounts])
    }

    /// SYNC §5.2 `review_history_delete`: permanent, only after the learner
    /// confirmed (ABOUT, DECK §11). The cards are new again (SYNC §7).
    func deleteReviewHistory(cards: [String]) async throws {
        try await perform("delete_review_history", ["cards": cards, "confirm": true])
    }

    /// A note with its deck and ID (`inza_core::NoteView` as JSON, so an
    /// edit sends back every field this app does not show).
    func note(key: String) async throws -> JSONValue {
        try await call("note", ["key": key], as: JSONValue.self)
    }

    /// Saves an edited note; the core answers a format problem with the
    /// deck validator's message and fix.
    func editNote(key: String, note: JSONValue) async throws {
        try await perform("edit_note", ["key": key, "note": note])
    }

    /// The cards of a note, in card order.
    func noteCards(key: String) async throws -> [NoteCard] {
        try await call("note_cards", ["key": key])
    }

    func deleteNote(key: String) async throws {
        try await perform("delete_note", ["key": key])
    }

    /// Brings an archived note and its cards back to study.
    func restoreNote(key: String) async throws {
        try await perform("restore_note", ["key": key])
    }

    // MARK: Sync issues

    /// The open conflicts and the events the server rejected (SYNC §9.5).
    func syncIssues() async throws -> SyncIssues {
        try await call("issues")
    }

    func resolve(conflict id: String, _ resolution: ConflictResolution) async throws {
        try await perform("resolve_conflict", resolution.arguments(id: id))
    }

    // MARK: Settings and stats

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

    func userSettings() async throws -> UserSettings {
        UserSettings(raw: try await call("user_settings", as: JSONValue.self))
    }

    func setUserSettings(_ settings: UserSettings) async throws {
        try await perform("set_user_settings", ["settings": settings.raw])
    }

    // MARK: Media

    /// The bytes of a blob on this device, if it is here.
    func media(sha256: String) async -> Data? {
        try? await run { try $0.getMedia(sha256: sha256) }
    }

    /// Media on this device, waiting to upload, and not downloaded yet.
    func mediaStatus() async throws -> MediaStatus {
        try Self.decode(MediaStatus.self, try await run { try $0.mediaStatus() })
    }
}
