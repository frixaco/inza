// JSON shapes of the core's serde types (crates/core, crates/sched), as the
// FFI returns them. Only the fields the app shows are decoded; the decoder
// converts snake_case keys.

import Foundation
import InzaCardView

/// `inza_core::DeckView`.
struct DeckInfo: Decodable, Hashable {
    var id: String
    var title: String
    var description: String?
    var language: String?
    var packageId: String?
    var preset: String
    /// `live`, `archived`, or `deleted`.
    var status: String
}

/// `inza_sched::DueCounts`.
struct DueCounts: Decodable, Hashable {
    var new: Int
    var learning: Int
    var review: Int
    var total: Int { new + learning + review }
    static let zero = DueCounts(new: 0, learning: 0, review: 0)
}

enum QueueKind: String, Decodable {
    case new, learning
    case interdayLearning = "interday_learning"
    case review
}

/// `inza_sched::QueueEntry`.
struct QueueEntry: Decodable, Hashable {
    var cardId: String
    var noteId: String
    var deckId: String
    var kind: QueueKind
    var dueMs: Int64?
}

/// `inza_sched::StudyQueue`.
struct StudyQueue: Decodable {
    var learning: [QueueEntry]
    var main: [QueueEntry]
    var counts: DueCounts
    var learnAheadSecs: Int
}

/// `inza_core::StudyNext`.
struct StudyNext: Decodable {
    var queue: StudyQueue
    var next: QueueEntry?
}

/// `inza_core::MediaInfo`.
struct MediaInfo: Decodable {
    var sha256: String
    var available: Bool
}

/// `inza_core::ShownCard`.
struct ShownCard: Decodable {
    var cardId: String
    var noteKey: String
    var deckId: String
    var deckTitle: String
    var card: Card
    var media: [String: MediaInfo]
    var autoplay: Bool
}

enum Phase: String, Decodable { case new, learning, review, relearning }

/// `inza_sched::Due`, tagged by `kind`.
enum Due: Decodable {
    case new(position: Int)
    case at(ms: Int64)
    case day(Int)

    enum CodingKeys: String, CodingKey { case kind, position, ms, day }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "at": self = .at(ms: try c.decode(Int64.self, forKey: .ms))
        case "day": self = .day(try c.decode(Int.self, forKey: .day))
        default: self = .new(position: (try? c.decode(Int.self, forKey: .position)) ?? 0)
        }
    }
}

/// `inza_sched::Schedule`.
struct Schedule: Decodable {
    var phase: Phase
    var due: Due
    var intervalDays: Int
    var stepSecs: Int

    /// The wait this schedule gives, as on a grade button: the time to a
    /// learning step's due moment, else the review interval, else the step.
    func nextLabel(now: Date = Date()) -> String {
        if case let .at(ms) = due { return Interval.format(TimeInterval(ms) / 1000 - now.timeIntervalSince1970) }
        if intervalDays > 0 { return Interval.format(TimeInterval(intervalDays) * 86_400) }
        if stepSecs > 0 { return Interval.format(TimeInterval(stepSecs)) }
        return "—"
    }
}

/// Short durations: `45s`, `10m`, `3h`, `5d`, `3.2mo`, `1.4y` (the design
/// system's interval style, the same as the web client).
enum Interval {
    static func format(_ seconds: TimeInterval) -> String {
        let s = max(0, seconds.rounded())
        if s < 60 { return "\(Int(s))s" }
        let m = s / 60
        if m < 60 { return "\(Int(m.rounded()))m" }
        let h = m / 60
        if h < 24 { return "\(Int(h.rounded()))h" }
        let d = h / 24
        if d < 30 { return "\(Int(d.rounded()))d" }
        let months = d / 30.4375
        if months < 12 { return "\(trim(months))mo" }
        return "\(trim(d / 365.25))y"
    }

    private static func trim(_ x: Double) -> String {
        guard x < 10 else { return String(Int(x.rounded())) }
        let one = (x * 10).rounded() / 10
        return one == one.rounded() ? String(Int(one)) : String(format: "%.1f", one)
    }
}

/// `inza_sched::AllAnswers`.
struct AllAnswers: Decodable {
    struct Outcome: Decodable { var schedule: Schedule }
    var again: Outcome
    var hard: Outcome
    var good: Outcome
    var easy: Outcome

    func outcome(_ grade: Int) -> Outcome {
        switch grade {
        case 1: again
        case 2: hard
        case 3: good
        default: easy
        }
    }
}

/// `inza_core::AnswerResult`.
struct AnswerResult: Decodable {
    var cardId: String
    var leeched: Bool
    var suspended: Bool
    var next: QueueEntry?
    var counts: DueCounts
}

// MARK: Import

/// `inza_core::import::ImportPreview`.
struct ImportPreview: Decodable {
    struct Target: Decodable {
        var deckId: String
        var mode: String
        var defaultMode: String
        var candidates: [DeckInfo]
        var titleDiffers: Bool
    }

    struct FieldConflict: Decodable {
        var field: String
        /// The version of the last import; nil when unknown or absent.
        var base: JSONValue?
        var learner: JSONValue
        var package: JSONValue
        var chosen: String
    }

    struct TypeChange: Decodable {
        var from: String
        var to: String
        var oldCards: [String]
        var newCards: [String]
        /// Old variant → new variant (default: equal variant IDs).
        var mapping: [String: String]
    }

    struct NoteUpdate: Decodable {
        var noteId: String
        var packageFields: [String]
        var tagsAdded: [String]
        var tagsRemoved: [String]
        var conflicts: [FieldConflict]
        var typeChange: TypeChange?
        var restored: Bool
        var personalFilled: Bool
        var mergeInvalid: Bool

        /// The import changes this note (an update with no change only
        /// moves its position; a conflict that keeps the learner's version
        /// changes nothing).
        var changes: Bool {
            !packageFields.isEmpty || !tagsAdded.isEmpty || !tagsRemoved.isEmpty || typeChange != nil || restored || personalFilled
                || conflicts.contains { $0.chosen == "package" }
        }
    }

    struct MissingNote: Decodable {
        var noteId: String
        var remembered: Bool
        var choice: String
    }

    struct Rename: Decodable {
        var oldNote: String
        var newNote: String
        var accepted: Bool
    }

    struct CardChanges: Decodable {
        var new: [String]
        var kept: [String]
        var restored: [String]
        var archived: [String]
        var deleted: [String]
    }

    struct AssetChange: Decodable { var path: String; var size: UInt64 }
    struct AssetChanges: Decodable {
        var added: [AssetChange]
        var replaced: [AssetChange]
        var removed: [AssetChange]
    }

    var packageId: String
    var title: String
    var target: Target
    var added: [String]
    var updated: [NoteUpdate]
    var unchanged: [String]
    var learnerCreated: [NoteUpdate]
    var missing: [MissingNote]
    var deleted: [String]
    var renames: [Rename]
    var cards: CardChanges
    var assets: AssetChanges
    /// Deck fields (`title`, `description`, `language`, `license`) that
    /// take the package version.
    var deckFields: [String] = []
    /// Deck fields that the learner and the package both changed.
    var deckConflicts: [FieldConflict] = []

    /// Every conflict, by note, including learner-created notes.
    var conflictNotes: [NoteUpdate] {
        (updated + learnerCreated).filter { !$0.conflicts.isEmpty }
    }
}

/// A card by its note type and variant ID (DECK §9): "Forward card",
/// "Reverse card", "Cloze c1", "Mask acl".
func variantName(type: String, variant: String) -> String {
    switch type {
    case "prompt_response": variant == "reverse" ? "Reverse card" : "Forward card"
    case "cloze": "Cloze \(variant)"
    default: "Mask \(variant)"
    }
}

/// `inza_sched::RepositionSpec`.
struct RepositionSpec {
    /// The first position, 0-based.
    var start: Int
    var step: Int
    /// Shuffle the cards (deterministic for `seed`).
    var randomize: Bool
    var seed: UInt32
    /// Move other new cards at or after `start` back to make room.
    var shiftExisting: Bool
}

/// `inza_core::CardRecordView`: one card of a note.
struct NoteCard: Decodable, Sendable {
    var id: String
    var variant: String
    var suspended: Bool
    /// `live` or `archived`.
    var status: String
}

/// `inza_core::import::ImportReport`.
struct ImportReport: Decodable {
    var deckId: String
}

/// `inza_core::import::ImportChoices`, encoded with snake_case keys.
struct ImportChoices: Encodable {
    enum Target {
        case auto
        case update(String)
        case separate
    }

    var target: Target = .auto
    /// Note ID → field → `learner` / `package`.
    var conflicts: [String: [String: String]] = [:]
    /// Note ID → every conflict of the note.
    var noteConflicts: [String: String] = [:]
    var allConflicts: String?
    /// Deck field (`title`, …) → `learner` / `package`.
    var deckConflicts: [String: String] = [:]
    /// Note ID → `keep` / `remove`.
    var missing: [String: String] = [:]
    var allMissing: String?
    var restoreDeleted: Set<String> = []
    /// Added note IDs whose possible rename the learner rejects.
    var rejectedRenames: Set<String> = []
    /// Note type changes: note ID → old variant → new variant.
    var typeMaps: [String: [String: String]] = [:]

    enum CodingKeys: String, CodingKey {
        case target, conflicts, noteConflicts = "note_conflicts", allConflicts = "all_conflicts", deckConflicts = "deck_conflicts", missing, allMissing = "all_missing"
        case restoreDeleted = "restore_deleted", rejectedRenames = "rejected_renames", typeMaps = "type_maps"
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch target {
        case .auto: try c.encode(["mode": "auto"], forKey: .target)
        case let .update(id): try c.encode(["mode": "update", "deck_id": id], forKey: .target)
        case .separate: try c.encode(["mode": "separate"], forKey: .target)
        }
        try c.encode(conflicts, forKey: .conflicts)
        try c.encode(noteConflicts, forKey: .noteConflicts)
        try c.encodeIfPresent(allConflicts, forKey: .allConflicts)
        try c.encode(deckConflicts, forKey: .deckConflicts)
        try c.encode(missing, forKey: .missing)
        try c.encodeIfPresent(allMissing, forKey: .allMissing)
        try c.encode(restoreDeleted.sorted(), forKey: .restoreDeleted)
        try c.encode(rejectedRenames.sorted(), forKey: .rejectedRenames)
        try c.encode(typeMaps, forKey: .typeMaps)
    }

    var json: String {
        String(decoding: (try? JSONEncoder().encode(self)) ?? Data("{}".utf8), as: UTF8.self)
    }
}

// MARK: Browse, conflicts, settings

/// `inza_core::CardRow`.
struct CardRow: Decodable, Hashable {
    var cardId: String
    var deckId: String
    var noteKey: String
    var variant: String
    var noteType: String
    var sortField: String
    var tags: [String]
    var phase: Phase
    var intervalDays: Int
    var reps: Int
    var lapses: Int
    var suspended: Bool
    var buried: Bool

    static func == (a: CardRow, b: CardRow) -> Bool { a.cardId == b.cardId }
    func hash(into h: inout Hasher) { h.combine(cardId) }
}

/// `inza_core::SearchQuery`: every set criterion must match. `state` is
/// a state filter (`new`, `learning`, `review`, `suspended`, `archived`, …).
struct SearchQuery: Encodable, Sendable {
    var deck: String?
    var text: String?
    var state: String?
    /// Rows to skip, and the most to return (0: no limit).
    var offset = 0
    var limit = 0
}

/// `inza_core::SearchPage`: one page of rows (after `offset`, at most
/// `limit`), the number of matches, and the matches per state filter
/// (`all` for none), so each tab shows its count from one search.
struct SearchPage: Decodable {
    var total: Int
    var counts: [String: Int]
    var rows: [CardRow]
}

/// `inza_core::ConflictEntry`.
struct ConflictEntry: Decodable {
    struct Field: Decodable {
        var fieldId: UInt32
        var name: String
        var current: JSONValue
        var proposed: JSONValue
    }

    var id: String
    var recordType: String
    var recordId: String
    var kind: String
    var fields: [Field]
    var open: Bool
}

/// The `issues` operation: open conflicts and the events the server
/// rejected (SYNC §9.5).
struct SyncIssues: Decodable {
    /// `inza_core::LostChange`: what a rejected change of this device held.
    struct Lost: Decodable {
        struct Field: Decodable { var fieldId: UInt32; var name: String; var value: JSONValue }
        var recordType: String
        var recordId: String
        var fields: [Field]
    }

    /// `inza_core::RejectedEntry`.
    struct Rejected: Decodable { var reason: String; var seq: Int64?; var lost: Lost? }
    var rejected: [Rejected]
    var conflicts: [ConflictEntry]
}

/// The learner's choice for one conflict: per field, the kept value, the
/// other value, or a new value (`FieldChoice` in the core), and for a
/// deleted record, whether to restore it.
struct ConflictResolution: Equatable {
    enum Pick: Equatable {
        case current, proposed
        case value(JSONValue)

        /// A new value for a text field, in the field's own shape: one
        /// part with only HTML. Empty text clears the field.
        static func html(_ text: String) -> Pick {
            let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
            return .value(t.isEmpty ? .null : [["html": .string(t)]])
        }
    }

    var picks: [UInt32: Pick] = [:]
    var restore = false

    /// True when every field has a pick. A field without a pick would keep
    /// the server value silently, so the app asks for each one.
    func isComplete(_ conflict: ConflictEntry) -> Bool {
        conflict.fields.allSatisfy { picks[$0.fieldId] != nil }
    }

    func arguments(id: String) -> [String: any Sendable] {
        var choices: [String: JSONValue] = [:]
        for (field, pick) in picks {
            choices[String(field)] = switch pick {
            case .current: ["choice": "current"]
            case .proposed: ["choice": "proposed"]
            case let .value(v): ["choice": "value", "value": v]
            }
        }
        return ["id": id, "choices": JSONValue.object(choices), "restore": restore]
    }
}

extension JSONValue {
    /// The HTML of a content field with at most one part that holds only
    /// HTML (DECK §1 short form), so it can be edited as text. nil when the
    /// value has media, labels or more parts.
    var editableHTML: String? {
        switch self {
        case .null: ""
        case let .string(s): s
        case let .array(parts) where parts.isEmpty: ""
        case let .array(parts) where parts.count == 1:
            if case let .object(o) = parts[0], o.count == 1 { o["html"]?.string } else { nil }
        default: nil
        }
    }
}

/// `inza_core::UserSettingsView`, kept as JSON so a write sends back every
/// field the app does not edit.
struct UserSettings: Sendable {
    var raw: JSONValue

    var typedAnswers: Bool {
        get { raw["typed_answers"]?.bool ?? true }
        set { raw["typed_answers"] = .bool(newValue) }
    }

    var dayStartHour: Int {
        get { raw["settings"]?["day_start_hour"]?.int ?? 4 }
        set { raw["settings"]?["day_start_hour"] = JSONValue(newValue) }
    }

    var timezone: String {
        get { raw["settings"]?["timezone"]?.string ?? "UTC" }
        set { raw["settings"]?["timezone"] = .string(newValue) }
    }

    /// Learning cards due this many minutes ahead show when nothing else
    /// is left.
    var learnAheadMins: Int {
        get { raw["settings"]?["learn_ahead_mins"]?.int ?? 20 }
        set { raw["settings"]?["learn_ahead_mins"] = JSONValue(newValue) }
    }

    /// Daily limits over all decks; nil: none.
    var newPerDay: Int? {
        get { raw["settings"]?["new_per_day"]?.int }
        set { raw["settings"]?["new_per_day"] = newValue.map { JSONValue($0) } ?? .null }
    }

    var reviewsPerDay: Int? {
        get { raw["settings"]?["reviews_per_day"]?.int }
        set { raw["settings"]?["reviews_per_day"] = newValue.map { JSONValue($0) } ?? .null }
    }

    /// Spread review due dates to even out busy days.
    var loadBalancing: Bool {
        get { raw["settings"]?["load_balancing"]?.bool ?? true }
        set { raw["settings"]?["load_balancing"] = .bool(newValue) }
    }
}

/// `inza_render::TypedComparison` from the core's `compare_typed`.
enum CoreTyped {
    static func compare(typed: String, expected: String) -> TypedComparison? {
        let json = compareTyped(typed: typed, expected: expected)
        return try? Card.decoder().decode(TypedComparison.self, from: Data(json.utf8))
    }
}

// MARK: Stats and presets

/// `inza_core::Stats`.
struct Stats: Decodable {
    struct ForecastDay: Decodable { var day: Int; var learning: Int; var review: Int }
    struct Retention: Decodable {
        var youngPassed: Int
        var youngFailed: Int
        var maturePassed: Int
        var matureFailed: Int
        var retention: Double?
        var youngRetention: Double?
        var matureRetention: Double?
        var answered: Int { youngPassed + youngFailed + maturePassed + matureFailed }
    }

    var due: DueCounts
    var totalCards: Int
    var newCards: Int
    var learningCards: Int
    var reviewCards: Int
    var suspendedCards: Int
    var archivedCards: Int
    var reviewsToday: Int
    var timeTodayMs: Int64
    var forecast: [ForecastDay]
    var retention: Retention
    /// One year of days, oldest first, the last one today (the
    /// ReviewHeatmap); empty when no card matches.
    var reviewsPerDay: [DayReviews]
    var streakDays: Int
    var totalReviews: Int
}

/// `inza_core::DayReviews`: `day` counts days since 1970-01-01 at the
/// user's day boundary.
struct DayReviews: Decodable, Equatable {
    var day: Int
    var reviews: Int
}

/// `inza_core::PresetView`, kept as JSON so a save sends back every field,
/// including the ones this app does not edit (FSRS parameters, order).
struct Preset: Sendable {
    var raw: JSONValue

    var id: String { raw["id"]?.string ?? "" }
    var name: String {
        get { raw["name"]?.string ?? id }
        set { raw["name"] = .string(newValue) }
    }
    var autoplay: Bool {
        get { raw["autoplay"]?.bool ?? true }
        set { raw["autoplay"] = .bool(newValue) }
    }

    /// A field of `preset` (`new_per_day`, `bury_new`, …).
    subscript(field: String) -> JSONValue? {
        get { raw["preset"]?[field] }
        set { raw["preset"]?[field] = newValue }
    }

    /// A field of `preset.order`.
    subscript(order field: String) -> String? {
        get { raw["preset"]?["order"]?[field]?.string }
        set { raw["preset"]?["order"]?[field] = JSONValue(newValue) }
    }

    var optimized: Bool { (self["fsrs_parameters"]?.array ?? []).isEmpty == false }
}

/// `inza_sched::OptimizeResult`.
struct OptimizeReport: Decodable {
    var improved: Bool
    var reviewCount: Int
    var logLossBefore: Double
    var logLossAfter: Double
}

// MARK: Media

/// `inza_core::MediaSyncReport`.
struct MediaSyncReport: Decodable {
    var uploaded: Int
    var alreadyOnServer: Int
    var tooLarge: [String]
    var uploadFailed: [String]
    var downloaded: Int
    var unavailable: [String]
    var downloadFailed: [String]

    var summary: String {
        var parts: [String] = []
        if uploaded > 0 { parts.append("\(uploaded) uploaded") }
        if downloaded > 0 { parts.append("\(downloaded) downloaded") }
        if !unavailable.isEmpty { parts.append("\(unavailable.count) not on the server yet") }
        let failed = uploadFailed.count + downloadFailed.count
        if failed > 0 { parts.append("\(failed) failed, retried at the next sync") }
        if !tooLarge.isEmpty { parts.append("\(tooLarge.count) over 100 MB") }
        return parts.isEmpty ? "Media up to date" : "Media: " + parts.joined(separator: ", ")
    }
}

/// `inza_core::MediaStatus`.
struct MediaStatus: Decodable {
    var local: Int
    var pendingUpload: Int
    var missing: Int
    var missingDueSoon: Int
}
