// The study session, the note editor's output, and the app's value helpers,
// on a fresh account with the sample deck.

import InzaCardView
import XCTest
@testable import Inza

@MainActor
final class StudySessionTests: XCTestCase {
    private var dir: URL!
    private var core: AppCore!

    override func setUp() async throws {
        dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        core = AppCore(url: dir.appendingPathComponent("account.sqlite"))
        _ = try await importSample(into: core)
    }

    override func tearDown() async throws {
        core = nil
        try? FileManager.default.removeItem(at: dir)
    }

    /// Undo removes the grade that was undone, not the highest one: after
    /// Easy then Again, one undo leaves Easy in the tally.
    func testUndoRemovesTheLastGradeFromTheTally() async throws {
        let session = StudySession(core: core, decks: ["example/kaishi"])
        try await session.start()
        for grade in [4, 1] {
            try await session.reveal(typed: [:])
            try await session.answer(grade)
        }
        XCTAssertEqual(session.tally, [1, 0, 0, 1])
        try await session.undo()
        XCTAssertEqual(session.tally, [0, 0, 0, 1])
        XCTAssertEqual(session.answered, 1)
    }

    /// Undo takes back only this app's own change. After another writer
    /// changed the account (here the transfer connection, which sync and
    /// media use), the core refuses: the answer and the other change both
    /// stay, and undo is off.
    func testUndoRefusesAfterAnotherWriter() async throws {
        let session = StudySession(core: core, decks: ["example/kaishi"])
        var notices: [StudySession.Notice] = []
        session.onNotice = { notices.append($0) }
        try await session.start()
        try await session.reveal(typed: [:])
        try await session.answer(3)
        XCTAssertTrue(session.canUndo)
        let next = try XCTUnwrap(session.current).entry.cardId
        let args = try AppCore.json(["cards": [next], "suspended": true])
        _ = try await core.transfers.run { try $0.call(op: "suspend", argsJson: args) }

        try await session.undo()
        XCTAssertEqual(notices, [.notUndone("Not undone: another program or a sync changed this account after your last change here. Undo takes back only your own last change.")])
        XCTAssertEqual(session.answered, 1)
        XCTAssertFalse(session.canUndo)
        let counts = try await core.queue(decks: []).counts
        XCTAssertEqual(counts.new, 5, "7 new cards: one answered, one suspended, and neither undone")
    }

    /// An import stops undo (the core cannot take one back). Undo then
    /// says so in a notice, as a sentence, instead of failing with the
    /// core's error; the answer before the import stays.
    func testUndoStopsAtAnImportWithANotice() async throws {
        let session = StudySession(core: core, decks: ["example/kaishi"])
        var notices: [StudySession.Notice] = []
        session.onNotice = { notices.append($0) }
        try await session.start()
        try await session.reveal(typed: [:])
        try await session.answer(3)
        XCTAssertEqual(session.undoLabel, "Answer")
        let package = try samplePackage(in: dir, replacing: oxygenLine, with: oxygenLine.replacingOccurrences(of: "Symbol for oxygen?", with: "Oxygen?"))
        _ = try await core.applyImport(package)
        try await session.refresh()
        XCTAssertNil(session.undoLabel, "the import is not undoable")

        try await session.undo()
        XCTAssertEqual(notices, [.notUndone("Not undone: the last change (Import) cannot be undone; change or delete what it did instead.")])
        XCTAssertEqual(session.answered, 1)
        let counts = try await core.queue(decks: []).counts
        XCTAssertEqual(counts.new, 6, "the answer stays")
    }

    /// Undoing an answer brings the card back with no notice; undoing
    /// another change names it.
    func testUndoNamesAChangeThatIsNotAnAnswer() async throws {
        let session = StudySession(core: core, decks: ["example/kaishi"])
        var notices: [StudySession.Notice] = []
        session.onNotice = { notices.append($0) }
        try await session.start()
        try await session.reveal(typed: [:])
        try await session.answer(3)
        try await session.undo()
        XCTAssertEqual(notices, [])
        try await session.buryCurrent()
        XCTAssertEqual(session.undoLabel, "Bury")
        try await session.undo()
        XCTAssertEqual(notices, [.buried, .undone("Bury")])
        XCTAssertEqual(StudyViewController.text(.undone("Bury")), "Undone: Bury.")
        XCTAssertEqual(undoText("Delete note"), "Undo delete note")
    }

    /// The unit tests' host app holds no account and no sign-in of the app
    /// (the simulator keeps those of the last UI test run), shows no
    /// screen, and so never syncs or refreshes anything during a test.
    func testHostAppKeepsOutOfTheTests() throws {
        XCTAssertTrue(TestHost.isActive)
        XCTAssertFalse(SyncSettings.standard.defaults === UserDefaults.standard)
        XCTAssertFalse(SyncSettings.standard.isSignedIn)
        XCTAssertTrue(AppCore.shared.url.path.hasPrefix(FileManager.default.temporaryDirectory.path), AppCore.shared.url.path)
        let windows = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap(\.windows)
        XCTAssertTrue(windows.allSatisfy { !($0.rootViewController is RootViewController) })
    }

    /// Answering every card Easy empties the queue; the session says done
    /// with no learning card coming back.
    func testSessionEndsWhenNothingIsDue() async throws {
        let session = StudySession(core: core, decks: ["example/kaishi"])
        try await session.start()
        var guardCount = 0
        while session.current != nil, guardCount < 50 {
            try await session.reveal(typed: [:])
            try await session.answer(4)
            guardCount += 1
        }
        guard case let .done(next) = session.state else { return XCTFail("not done: \(session.state)") }
        XCTAssertNil(next)
        XCTAssertEqual(session.counts.total, 0)
        XCTAssertEqual(session.answered, 7)
    }

    /// Answering before the reveal does nothing.
    func testAnswerNeedsReveal() async throws {
        let session = StudySession(core: core, decks: ["example/kaishi"])
        try await session.start()
        let first = session.current?.entry.cardId
        try await session.answer(3)
        XCTAssertEqual(session.current?.entry.cardId, first)
        XCTAssertEqual(session.answered, 0)
    }

    /// The editor writes changed HTML, keeps part media and labels, and
    /// leaves out an optional field that was emptied. The core accepts it.
    func testEditedNoteKeepsMediaAndDropsEmptyOptionalFields() async throws {
        let key = "example/kaishi:kaishi-0002-私"
        let view = try await core.note(key: key)
        let note = try XCTUnwrap(view["note"])
        XCTAssertNotNil(note["reverse"])
        var draft = NoteDraft(note: note)
        draft.html[.init(field: "prompt", part: 0)] = "watashi"
        draft.html[.init(field: "reverse", part: 0)] = "  "
        let edited = draft.result()
        XCTAssertEqual(edited["prompt"]?.array?.first?["html"], "watashi")
        XCTAssertEqual(edited["prompt"]?.array?.first?["media"], note["prompt"]?.array?.first?["media"])
        XCTAssertNotNil(edited["prompt"]?.array?.first?["media"])
        XCTAssertNil(edited["reverse"], "an emptied optional field is left out")
        XCTAssertEqual(edited["answer"], note["answer"], "untouched fields go back unchanged")
        try await core.editNote(key: key, note: edited)
        let saved = try await core.note(key: key)
        XCTAssertEqual(saved["note"]?["prompt"]?.array?.first?["html"], "watashi")
        XCTAssertNil(saved["note"]?["reverse"])
    }

    /// Make cloze takes the next unused cloze ID of the whole text, so a
    /// gap in the IDs is never filled (DECK §10: IDs are not renumbered).
    func testMakeClozeTakesTheNextUnusedID() {
        XCTAssertEqual(NoteEditorViewController.nextClozeId(["no cloze yet"]), "c1")
        XCTAssertEqual(NoteEditorViewController.nextClozeId([
            #"<span data-cloze="c1">a</span> <span data-cloze='c3'>b</span>"#, #"<span data-cloze = "c2">c</span>"#,
        ]), "c4")
    }

    /// Answers Easy until the card on screen belongs to `note`.
    private func advance(_ session: StudySession, to note: String) async throws {
        var steps = 0
        while let c = session.current, !c.front.noteKey.hasSuffix(":\(note)"), steps < 20 {
            try await session.reveal(typed: [:])
            try await session.answer(4)
            steps += 1
        }
        XCTAssertEqual(session.current.map { String($0.front.noteKey.split(separator: ":").last ?? "") }, note)
    }

    /// Bury and suspend take the card on screen out of today, show their
    /// notice, and move on; suspend also shows in Browse.
    func testBuryAndSuspendTakeTheCardOutOfToday() async throws {
        let session = StudySession(core: core, decks: ["example/kaishi"])
        var notices: [StudySession.Notice] = []
        session.onNotice = { notices.append($0) }
        try await session.start()
        let buried = try XCTUnwrap(session.current?.entry.cardId)
        try await session.buryCurrent()
        let suspended = try XCTUnwrap(session.current?.entry.cardId)
        XCTAssertNotEqual(suspended, buried)
        try await session.suspendCurrent()
        XCTAssertEqual(notices, [.buried, .suspended])
        XCTAssertEqual(session.counts.new, 5)
        let queue = try await core.queue(decks: ["example/kaishi"])
        let due = Set((queue.learning + queue.main).map(\.cardId))
        XCTAssertFalse(due.contains(buried))
        XCTAssertFalse(due.contains(suspended))
        XCTAssertNotEqual(session.current?.entry.cardId, suspended)
        let rows = try await core.search(SearchQuery(state: "suspended")).rows
        XCTAssertEqual(rows.map(\.cardId), [suspended])
    }

    /// After a sync: a card that another device answered leaves the
    /// screen; a revealed card stays, with new counts.
    func testRefreshAfterAnotherDeviceAnswered() async throws {
        let session = StudySession(core: core, decks: ["example/kaishi"])
        try await session.start()
        let first = try XCTUnwrap(session.current?.entry.cardId)
        _ = try await core.answer(card: first, grade: 4, durationMs: 1000, decks: ["example/kaishi"])
        try await session.refresh()
        XCTAssertNotEqual(session.current?.entry.cardId, first)

        let second = try XCTUnwrap(session.current?.entry.cardId)
        try await session.reveal(typed: [:])
        _ = try await core.answer(card: second, grade: 4, durationMs: 1000, decks: ["example/kaishi"])
        try await session.refresh()
        XCTAssertEqual(session.current?.entry.cardId, second, "the learner is reading this answer")
        XCTAssertEqual(session.counts.new, 5)
    }

    /// Again with a 2-hour step and nothing else due: done, and the card
    /// comes back when it enters the learn-ahead window (due − learn ahead).
    func testDoneSaysWhenTheLearningCardComesBack() async throws {
        var preset = try await core.preset(deck: "example/kaishi")
        preset["learning_steps_mins"] = [120]
        try await core.setPreset(preset)
        // The day starts an hour ago, so the 2-hour step stays in today
        // at any time of day (between 02:00 and 04:00 UTC it crossed the
        // default 04:00 day start and the card was rightly not due today).
        var settings = try await core.userSettings()
        settings.timezone = "UTC"
        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = TimeZone(identifier: "UTC")!
        settings.dayStartHour = (utc.component(.hour, from: Date()) + 23) % 24
        try await core.setUserSettings(settings)
        let session = StudySession(core: core, decks: ["example/kaishi"])
        try await session.start()
        try await session.reveal(typed: [:])
        try await session.answer(1)
        var steps = 0
        while session.current != nil, steps < 20 {
            try await session.reveal(typed: [:])
            try await session.answer(4)
            steps += 1
        }
        guard case let .done(next) = session.state else { return XCTFail("not done: \(session.state)") }
        let queue = try await core.queue(decks: ["example/kaishi"])
        // The step is 2 h; the scheduler adds up to 5 minutes of fuzz.
        let earliest = Date().addingTimeInterval(120 * 60 - TimeInterval(queue.learnAheadSecs) - 60)
        let at = try XCTUnwrap(next, "a learning card comes back today")
        XCTAssertGreaterThanOrEqual(at, earliest)
        XCTAssertLessThanOrEqual(at, earliest.addingTimeInterval(60 + 300 + 60))
    }

    /// The typed answer is compared on reveal, per slot; the core ignores
    /// outer whitespace and marks a wrong article.
    func testTypedAnswerIsComparedOnReveal() async throws {
        let session = StudySession(core: core, decks: ["example/kaishi"])
        try await session.start()
        try await advance(session, to: "de-tisch")
        let slot = try XCTUnwrap(session.current?.front.card.typed.first?.slot)
        try await session.reveal(typed: [slot: " der Tisch "])
        XCTAssertEqual(session.current?.comparisons[slot]?.correct, true)
        XCTAssertEqual(session.current?.comparisons[slot]?.expected, "der Tisch")

        // Not answered: a new session shows the card again.
        let again = StudySession(core: core, decks: ["example/kaishi"])
        try await again.start()
        try await advance(again, to: "de-tisch")
        try await again.reveal(typed: [slot: "die Tisch"])
        XCTAssertEqual(again.current?.comparisons[slot]?.correct, false)
        XCTAssertEqual(again.current?.comparisons[slot]?.segments.contains { $0.kind == .missing }, true)
    }

    func testIntervalFormat() {
        XCTAssertEqual(Interval.format(45), "45s")
        XCTAssertEqual(Interval.format(59.6), "1m")
        XCTAssertEqual(Interval.format(10 * 60), "10m")
        XCTAssertEqual(Interval.format(23 * 3600), "23h")
        XCTAssertEqual(Interval.format(29 * 86_400), "29d")
        XCTAssertEqual(Interval.format(97 * 86_400), "3.2mo")
        XCTAssertEqual(Interval.format(511 * 86_400), "1.4y")
        XCTAssertEqual(Interval.format(-5), "0s")
    }

    /// The core's u32 fields reject `4.0`: whole numbers go out as integers.
    func testWholeNumbersEncodeAsIntegers() throws {
        let v: JSONValue = ["n": 4, "r": .number(0.9)]
        XCTAssertEqual(try v.encoded(), #"{"n":4,"r":0.9}"#)
        let args = try AppCore.json(["v": v])
        XCTAssertTrue(args.contains(#""n":4,"#), args)
        let back = try JSONDecoder().decode(JSONValue.self, from: Data(args.utf8))
        XCTAssertEqual(back["v"]?["r"]?.double, 0.9)
    }

    // MARK: Day changes

    /// The next day start is the next time the clock in the account's
    /// time zone shows the start hour, also across a daylight saving
    /// change (then it is 25 hours after the last one).
    func testNextDayStart() throws {
        let tashkent = try XCTUnwrap(TimeZone(identifier: "Asia/Tashkent"))
        let iso = ISO8601DateFormatter()
        func next(_ at: String, _ zone: TimeZone, _ hour: Int = 4) -> String {
            iso.string(from: DayWatch.nextDayStart(after: iso.date(from: at)!, hour: hour, timeZone: zone))
        }
        // 03:00 in Tashkent (UTC+5): today at 04:00; 05:00: tomorrow.
        XCTAssertEqual(next("2026-11-01T22:00:00Z", tashkent), "2026-11-01T23:00:00Z")
        XCTAssertEqual(next("2026-11-01T00:00:00Z", tashkent), "2026-11-01T23:00:00Z")
        // New York leaves daylight saving time at 02:00 on 1 November 2026.
        let newYork = try XCTUnwrap(TimeZone(identifier: "America/New_York"))
        XCTAssertEqual(next("2026-10-31T09:00:00Z", newYork), "2026-11-01T09:00:00Z")
    }

    /// The watch waits until the next day start of the account's setting
    /// and then tells the screens; a time zone or clock change of the
    /// phone tells them at once.
    func testDayWatchTellsTheScreens() async throws {
        var settings = try await core.userSettings()
        settings.timezone = "Asia/Tashkent"
        settings.dayStartHour = 4
        try await core.setUserSettings(settings)
        let clock = ManualClock()
        let watch = DayWatch(core: core)
        watch.sleep = { try await clock.sleep($0) }
        watch.now = { ISO8601DateFormatter().date(from: "2026-11-01T10:00:00Z")! }
        var posts = 0
        let observer = NotificationCenter.default.addObserver(forName: DayWatch.didChange, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { posts += 1 }
        }
        defer { NotificationCenter.default.removeObserver(observer) }
        watch.start()
        // 23:00Z is 04:00 in Tashkent: 13 hours and the extra second.
        await eventually("the watch waits for the day start") { clock.pending == [13 * 3600 + 1] }
        XCTAssertEqual(posts, 0)
        clock.fire()
        await eventually("the new day was posted") { posts >= 1 }

        let before = posts
        NotificationCenter.default.post(name: UIApplication.significantTimeChangeNotification, object: nil)
        await eventually("a clock change was posted") { posts > before }
    }

    /// The study screen is done for today. A new study day starts (here
    /// the cards are made due while it shows "done"): the day change
    /// brings the card on screen without leaving the screen.
    func testStudyScreenShowsCardsOfANewDay() async throws {
        let cards = try await core.queue(decks: []).main.map(\.cardId)
        XCTAssertEqual(cards.count, 7)
        try await core.setDue(cards: cards, spec: "5")
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        let study = StudyViewController(deck: nil, core: core)
        window.rootViewController = UINavigationController(rootViewController: study)
        window.isHidden = false
        defer { window.isHidden = true }
        func showAnswer(in v: UIView) -> InzaButton? {
            if let b = v as? InzaButton, b.configuration?.title == "Show answer" { return b }
            return v.subviews.lazy.compactMap(showAnswer(in:)).first
        }
        func visible(_ v: UIView?) -> Bool {
            guard let v else { return false }
            var view: UIView? = v
            while let u = view { if u.isHidden { return false }; view = u.superview }
            return true
        }
        func doneTitle(in v: UIView) -> UILabel? {
            if let l = v as? UILabel, l.text == "Done for now" { return l }
            return v.subviews.lazy.compactMap(doneTitle(in:)).first
        }
        await eventually("the done state shows", timeout: 20) { visible(doneTitle(in: study.view)) }
        XCTAssertFalse(visible(showAnswer(in: study.view)), "nothing is due")

        try await core.setDue(cards: cards, spec: "0")
        NotificationCenter.default.post(name: DayWatch.didChange, object: nil)
        await eventually("the new day's card shows", timeout: 20) { visible(showAnswer(in: study.view)) }
    }
}
