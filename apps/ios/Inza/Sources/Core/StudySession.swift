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

    /// What happened to the answered card, for a short notice.
    enum Notice: Equatable {
        case leechSuspended
        case leechTagged
        case buried
        case suspended
        case undone(String)
    }

    let core: AppCore
    let decks: [String]
    private(set) var state: State = .loading
    private(set) var counts = DueCounts.zero
    /// The grades of this session's answers, oldest first. Undo removes
    /// the last one.
    private var grades: [Int] = []
    private(set) var canUndo = false
    private var busy = false

    /// Called after every change of `state`, `counts`, or `canUndo`.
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
    /// already holds the next card and the counts; the queue (which reads
    /// every card of the filter) is read again only when it has none.
    private func load(after answered: AnswerResult? = nil) async throws {
        canUndo = await core.undoLabel() != nil
        if let answered, let next = answered.next {
            counts = answered.counts
            let front = try await core.show(card: next.cardId, back: false)
            state = .card(Current(entry: next, front: front, shownAt: Date()))
            onChange?()
            return
        }
        let queue = try await core.queue(decks: decks)
        counts = queue.counts
        let filter = try AppCore.json(["decks": decks])
        let id = try await core.run { try $0.nextCard(filterJson: filter) }
        let entry = id.flatMap { id in (queue.learning + queue.main).first { $0.cardId == id } }
            ?? id.map { QueueEntry(cardId: $0, noteId: "", deckId: "", kind: .review, dueMs: nil) }
        guard let entry else {
            let soonest = queue.learning.compactMap(\.dueMs).min()
            state = .done(nextLearningAt: soonest.map {
                Date(timeIntervalSince1970: TimeInterval($0) / 1000 - TimeInterval(queue.learnAheadSecs))
            })
            onChange?()
            return
        }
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
        guard let c = current, c.revealed, !busy, (1...4).contains(grade) else { return }
        busy = true
        defer { busy = false }
        // A long pause (the learner left the phone) is not answer time.
        let duration = min(Int(Date().timeIntervalSince(c.shownAt) * 1000), 60_000)
        let result = try await core.answer(card: c.entry.cardId, grade: grade, durationMs: duration, decks: decks)
        grades.append(grade)
        if result.leeched { onNotice?(result.suspended ? .leechSuspended : .leechTagged) }
        AppCore.localChange()
        try await load(after: result)
    }

    /// Undoes the last change (usually the last answer) and shows the card
    /// the core picks next, which is the undone card.
    func undo() async throws {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        let label = try await core.undo()
        // The core labels an undone review "Answer" (crates/core study.rs).
        if label == "Answer", !grades.isEmpty { grades.removeLast() }
        onNotice?(.undone(label))
        AppCore.localChange()
        try await load()
    }

    /// Buries the card on screen until tomorrow.
    func buryCurrent() async throws {
        try await flag("bury", ["cards": [current?.entry.cardId].compactMap { $0 }], notice: .buried)
    }

    /// Suspends the card on screen.
    func suspendCurrent() async throws {
        try await flag("suspend", ["cards": [current?.entry.cardId].compactMap { $0 }, "suspended": true], notice: .suspended)
    }

    private func flag(_ op: String, _ args: [String: any Sendable], notice: Notice) async throws {
        guard current != nil, !busy else { return }
        busy = true
        defer { busy = false }
        try await core.perform(op, args)
        onNotice?(notice)
        AppCore.localChange()
        try await load()
    }

    /// After a sync or an edit elsewhere: new counts, the card again with
    /// new content when it is still on its front, or the next card when the
    /// session was done. A revealed card is left alone.
    func refresh() async throws {
        guard !busy else { return }
        switch state {
        case .loading: return
        case .done: try await load()
        case let .card(c):
            let queue = try await core.queue(decks: decks)
            let stillDue = (queue.learning + queue.main).contains { $0.cardId == c.entry.cardId }
            if c.revealed || stillDue {
                // Keep the card (and what the learner typed); new counts.
                counts = queue.counts
                onChange?()
            } else {
                // Another device answered it.
                try await load()
            }
        }
    }
}
