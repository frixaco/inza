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

    /// The wait this schedule gives, in seconds from `now`, for the label
    /// on a grade button.
    func wait(now: Date = Date()) -> TimeInterval? {
        switch due {
        case .new: return nil
        case let .at(ms): return max(0, TimeInterval(ms) / 1000 - now.timeIntervalSince1970)
        case .day:
            if phase == .review { return TimeInterval(max(1, intervalDays)) * 86_400 }
            return TimeInterval(max(86_400, stepSecs))
        }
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
        var learner: JSONValue
        var package: JSONValue
        var chosen: String
    }

    struct NoteUpdate: Decodable {
        var noteId: String
        var packageFields: [String]
        var tagsAdded: [String]
        var tagsRemoved: [String]
        var conflicts: [FieldConflict]
        var restored: Bool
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

    /// Every conflict, by note, including learner-created notes.
    var conflictNotes: [NoteUpdate] {
        (updated + learnerCreated).filter { !$0.conflicts.isEmpty }
    }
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
    var allConflicts: String?
    /// Note ID → `keep` / `remove`.
    var missing: [String: String] = [:]
    var allMissing: String?
    var restoreDeleted: Set<String> = []

    enum CodingKeys: String, CodingKey {
        case target, conflicts, allConflicts = "all_conflicts", missing, allMissing = "all_missing"
        case restoreDeleted = "restore_deleted"
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch target {
        case .auto: try c.encode(["mode": "auto"], forKey: .target)
        case let .update(id): try c.encode(["mode": "update", "deck_id": id], forKey: .target)
        case .separate: try c.encode(["mode": "separate"], forKey: .target)
        }
        try c.encode(conflicts, forKey: .conflicts)
        try c.encodeIfPresent(allConflicts, forKey: .allConflicts)
        try c.encode(missing, forKey: .missing)
        try c.encodeIfPresent(allMissing, forKey: .allMissing)
        try c.encode(restoreDeleted.sorted(), forKey: .restoreDeleted)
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

/// `inza_core::UserSettingsView`, kept as raw JSON so a write sends back
/// every field the app does not edit.
struct UserSettings {
    var raw: [String: Any]

    var typedAnswers: Bool {
        get { raw["typed_answers"] as? Bool ?? true }
        set { raw["typed_answers"] = newValue }
    }

    var dayStartHour: Int {
        get { (raw["settings"] as? [String: Any])?["day_start_hour"] as? Int ?? 4 }
        set {
            var s = raw["settings"] as? [String: Any] ?? [:]
            s["day_start_hour"] = newValue
            raw["settings"] = s
        }
    }

    var timezone: String {
        get { (raw["settings"] as? [String: Any])?["timezone"] as? String ?? "UTC" }
        set {
            var s = raw["settings"] as? [String: Any] ?? [:]
            s["timezone"] = newValue
            raw["settings"] = s
        }
    }
}

/// Any JSON value, for fields whose shape depends on the note type.
enum JSONValue: Decodable, Hashable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() { self = .null }
        else if let b = try? c.decode(Bool.self) { self = .bool(b) }
        else if let n = try? c.decode(Double.self) { self = .number(n) }
        else if let s = try? c.decode(String.self) { self = .string(s) }
        else if let a = try? c.decode([JSONValue].self) { self = .array(a) }
        else { self = .object(try c.decode([String: JSONValue].self)) }
    }

    /// Readable text: strings without HTML tags, lists one per line.
    var display: String {
        switch self {
        case .null: return "—"
        case let .bool(b): return b ? "yes" : "no"
        case let .number(n): return n.rounded() == n ? String(Int(n)) : String(n)
        case let .string(s):
            return s.replacingOccurrences(of: "<[^>]+>", with: "", options: .regularExpression)
                .replacingOccurrences(of: "&amp;", with: "&").replacingOccurrences(of: "&lt;", with: "<")
                .replacingOccurrences(of: "&gt;", with: ">")
        case let .array(a): return a.map(\.display).joined(separator: "\n")
        case let .object(o):
            if let html = o["html"] { return html.display }
            return o.keys.sorted().map { "\($0): \(o[$0]!.display)" }.joined(separator: "\n")
        }
    }
}

/// `inza_render::TypedComparison` from the core's `compare_typed`.
enum CoreTyped {
    static func compare(typed: String, expected: String) -> TypedComparison? {
        let json = compareTyped(typed: typed, expected: expected)
        return try? Card.decoder().decode(TypedComparison.self, from: Data(json.utf8))
    }
}
