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
        let sample = try XCTUnwrap(Bundle.main.resourceURL?.appendingPathComponent("SampleDeck/kaishi"))
        let package = try prepareImport(path: sample.path)
        _ = try await core.run { try $0.applyImport(package: package, choicesJson: ImportChoices().json) }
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
        let view = try await core.call("note", ["key": key], as: JSONValue.self)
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
        try await core.perform("edit_note", ["key": key, "note": edited])
        let saved = try await core.call("note", ["key": key], as: JSONValue.self)
        XCTAssertEqual(saved["note"]?["prompt"]?.array?.first?["html"], "watashi")
        XCTAssertNil(saved["note"]?["reverse"])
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
}
