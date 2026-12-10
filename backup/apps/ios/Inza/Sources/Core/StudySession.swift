// One study session over a filter (one deck, or every deck): the card on
// screen, its reveal, the grade intervals, and the session tally. Every
// write goes through the core; the view only draws `state`.

import Foundation
import InzaCardView

@MainActor
final class StudySession {
    enum State {
        case loading
        /// A card is on screen. `back` is set after the reveal.
        case card(Current)
        /// Nothing to show now. `nextLearningAt` is when a learning card
        /// comes back today, if one does.
        case done(nextLearningAt: Date?)
    }

    struct Current {
        var entry: QueueEntry
        var front: ShownCard
        var back: ShownCard?
        var answers: AllAnswers?
        var comparisons: [UInt32: TypedComparison] = [:]
        var shownAt: Date

        var shown: ShownCard { back ?? front }
        var revealed: Bool { back != nil }
    }

    /// What happened, for a notice.
    enum Notice: Equatable {
        case leechSuspended
        case leechTagged
        case buried
        case suspended
        /// The label of a change undo took back that was not an answer.
        case undone(String)
        /// Undo refused, with the core's reason: the account changed after
        /// this app's last change, or the last change was an import or a
        /// delete of review history, which stop undo.
        case notUndone(String)
    }

    let core: AppCore
    let decks: [String]
    private(set) var state: State = .loading
    private(set) var counts = DueCounts.zero
    /// The grades of this session's answers, oldest first. Undo removes
    /// the last one.
    private var grades: [Int] = []
    /// The change undo would take back (the core's `own_undo_label`),
    /// always one of this app's; nil: none.
    private(set) var undoLabel: String?
    var canUndo: Bool { undoLabel != nil }
    private var busy = false

    /// Called after every change of `state`, `counts`, or `undoLabel`.
    var onChange: (() -> Void)?
    /// Called once per notice.
    var onNotice: ((Notice) -> Void)?

    init(core: AppCore = .shared, decks: [String]) {
        self.core = core
        self.decks = decks
    }

    var answered: Int { grades.count }
    /// Answers in this session by grade (Again … Easy).
    var tally: [Int] { (1...4).map { g in grades.filter { $0 == g }.count } }
    var current: Current? { if case let .card(c) = state { c } else { nil } }

    // MARK: Flow

    /// Shows the next card the core picks, or the done state.
    func start() async throws {
        try await load()
    }

    /// Shows the next card. `answered`: the result of an answer, which
    /// already holds the next card and the counts. Without one (or when it
    /// has no next card, to know when a learning card comes back) the
    /// queue is read.
    private func load(after answered: AnswerResult? = nil) async throws {
        undoLabel = await core.undoLabel()
        if let answered, let next = answered.next {
            counts = answered.counts
            return try await show(next)
        }
        let study = try await core.studyNext(decks: decks)
        let queue = study.queue
        counts = queue.counts
        guard let next = study.next else {
            let soonest = queue.learning.compactMap(\.dueMs).min()
            state = .done(nextLearningAt: soonest.map {
                Date(timeIntervalSince1970: TimeInterval($0) / 1000 - TimeInterval(queue.learnAheadSecs))
            })
            onChange?()
            return
        }
        try await show(next)
    }

    private func show(_ entry: QueueEntry) async throws {
        let front = try await core.show(card: entry.cardId, back: false)
        state = .card(Current(entry: entry, front: front, shownAt: Date()))
        onChange?()
    }

    /// Reveals the answer. `typed` is what the learner typed, by slot; the
    /// core compares it with each expected answer.
    func reveal(typed: [UInt32: String]) async throws {
        guard var c = current, !c.revealed, !busy else { return }
        busy = true
        defer { busy = false }
        let back = try await core.show(card: c.entry.cardId, back: true)
        let answers = try await core.previewAnswers(card: c.entry.cardId)
        var comparisons: [UInt32: TypedComparison] = [:]
        for slot in back.card.typed {
            guard let expected = slot.expected else { continue }
            comparisons[slot.slot] = CoreTyped.compare(typed: typed[slot.slot] ?? "", expected: expected)
        }
        // The card may have changed while the reveal ran (a sync).
        guard current?.entry.cardId == c.entry.cardId else { return }
        c.back = back
        c.answers = answers
        c.comparisons = comparisons
        state = .card(c)
        onChange?()
    }

    /// Grades the revealed card (1 Again … 4 Easy) and moves on.
    func answer(_ grade: Int) async throws {
        guard let c = current, c.revealed, (1...4).contains(grade) else { return }
        try await change {
            // A long pause (the learner left the phone) is not answer time.
            let duration = min(Int(Date().timeIntervalSince(c.shownAt) * 1000), 60_000)
            let result = try await $0.answer(card: c.entry.cardId, grade: grade, durationMs: duration, decks: self.decks)
            self.grades.append(grade)
            if result.leeched { self.onNotice?(result.suspended ? .leechSuspended : .leechTagged) }
            return result
        }
    }

    /// Undoes this app's last change (usually the last answer) and shows
    /// the card the core picks next, which is the undone card. When the
    /// core refuses (another writer changed the account after it, or it
    /// was an import or a delete of review history), nothing changes and
    /// the notice says why.
    func undo() async throws {
        try await change {
            do {
                let label = try await $0.undo()
                // The core labels an undone review "Answer" (crates/core study.rs);
                // the card on screen again says what an answer undo did.
                if label == "Answer" {
                    if !self.grades.isEmpty { self.grades.removeLast() }
                } else {
                    self.onNotice?(.undone(label))
                }
            } catch let InzaError.Failed(kind, message, json) where kind == "undo_blocked" || message.contains("not undone:") {
                var reason = describe(InzaError.Failed(kind: kind, message: message, json: json))
                if kind == "undo_blocked" { reason += " Undo takes back only your own last change." }
                self.onNotice?(.notUndone(reason))
            }
            return nil
        }
    }

    /// Buries the card on screen until tomorrow.
    func buryCurrent() async throws {
        guard let card = current?.entry.cardId else { return }
        try await change {
            try await $0.bury(cards: [card])
            self.onNotice?(.buried)
            return nil
        }
    }

    /// Suspends the card on screen.
    func suspendCurrent() async throws {
        guard let card = current?.entry.cardId else { return }
        try await change {
            try await $0.suspend(cards: [card])
            self.onNotice?(.suspended)
            return nil
        }
    }

    /// One change at a time: runs `body`, tells the screens and sync, and
    /// shows the next card (from the answer result, if `body` answered).
    private func change(_ body: (AppCore) async throws -> AnswerResult?) async throws {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        let answered = try await body(core)
        AppCore.localChange()
        try await load(after: answered)
    }

    /// After a sync, an edit elsewhere, or a new study day: new counts, the
    /// undo label, and the same card while it is still due or revealed (what the learner
    /// typed stays), else the next card; when the session was done, the
    /// next card if one is due now.
    func refresh() async throws {
        guard !busy else { return }
        switch state {
        case .loading: return
        case .done: try await load()
        case let .card(c):
            let queue = try await core.queue(decks: decks)
            let stillDue = (queue.learning + queue.main).contains { $0.cardId == c.entry.cardId }
            if c.revealed || stillDue {
                // Keep the card (and what the learner typed); new counts,
                // and undo off when another writer changed the account.
                counts = queue.counts
                undoLabel = await core.undoLabel()
                onChange?()
            } else {
                // Another device answered it.
                try await load()
            }
        }
    }
}
