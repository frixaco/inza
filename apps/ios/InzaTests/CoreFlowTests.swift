// The app's bridge to the Rust core (inza-ffi) on a fresh account: import
// the bundled sample deck through prepare, preview and apply, then study
// (show, preview answers, answer, undo), and lay out math.

import InzaCardView
import XCTest
@testable import Inza

final class CoreFlowTests: XCTestCase {
    private var dir: URL!
    private var core: AppCore!

    override func setUpWithError() throws {
        dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        core = AppCore(url: dir.appendingPathComponent("account.sqlite"))
    }

    override func tearDownWithError() throws {
        core = nil
        try? FileManager.default.removeItem(at: dir)
    }

    func testImportStudyAnswerUndo() async throws {
        let package = try prepareImport(path: try sampleDeckURL.path)
        XCTAssertEqual(package.deckId(), "example/kaishi")
        let preview = try await core.previewImport(package, choices: ImportChoices())
        XCTAssertEqual(preview.target.mode, "new")
        XCTAssertEqual(preview.added.count, 6)
        XCTAssertTrue(preview.missing.isEmpty)
        let deck = try await core.applyImport(package)
        let decks = try await core.decks()
        XCTAssertEqual(decks.map(\.title), ["Kaishi 1.5k"])

        let queue = try await core.queue(decks: [deck])
        XCTAssertEqual(queue.counts.new, 7)
        let first = try XCTUnwrap((queue.learning + queue.main).first)

        let front = try await core.show(card: first.cardId, back: false)
        XCTAssertTrue(front.card.answer.isEmpty)
        let back = try await core.show(card: first.cardId, back: true)
        XCTAssertFalse(back.card.answer.isEmpty)

        let answers = try await core.previewAnswers(card: first.cardId)
        XCTAssertNotEqual(answers.good.schedule.nextLabel(), "—")

        let result = try await core.answer(card: first.cardId, grade: 3, durationMs: 1200, decks: [deck])
        XCTAssertEqual(result.cardId, first.cardId)
        XCTAssertEqual(result.counts.new, 6)
        XCTAssertNotNil(result.next)
        XCTAssertNotEqual(result.next?.cardId, first.cardId)

        let label = await core.undoLabel()
        XCTAssertEqual(label, "Answer")
        let undone = try await core.undo()
        XCTAssertEqual(undone, "Answer")
        let again = try await core.queue(decks: [deck])
        XCTAssertEqual(again.counts.new, 7)
        XCTAssertEqual((again.learning + again.main).first?.cardId, first.cardId, "the undone card is first again")
    }

    /// Re-import without one note: the preview lists it as missing (Keep by
    /// default); the app's Remove choice archives it.
    func testReimportMissingNoteRemove() async throws {
        let deck = try await importSample(into: core)
        let package = try samplePackage(in: dir, replacing: oxygenLine, with: "")
        let defaults = try await core.previewImport(package, choices: ImportChoices())
        XCTAssertEqual(defaults.target.mode, "update")
        XCTAssertEqual(defaults.missing.map(\.noteId), ["oxygen"])
        XCTAssertEqual(defaults.missing.first?.choice, "keep")

        var choices = ImportChoices()
        choices.target = .update(deck)
        choices.missing["oxygen"] = "remove"
        let removing = try await core.previewImport(package, choices: choices)
        XCTAssertEqual(removing.missing.first?.choice, "remove")
        _ = try await core.applyImport(package, choices: choices)
        let queue = try await core.queue(decks: [deck])
        XCTAssertEqual(queue.counts.new, 6)
    }

    /// The learner and the package change one field: the preview shows a
    /// conflict with the learner version chosen; the package pick wins.
    func testReimportConflictTakesPackageWhenChosen() async throws {
        let deck = try await importSample(into: core)
        let key = "example/kaishi:oxygen"
        let view = try await core.note(key: key)
        var note = try XCTUnwrap(view["note"])
        note["prompt"] = [["html": "Mine?"]]
        try await core.editNote(key: key, note: note)
        let package = try samplePackage(in: dir, replacing: oxygenLine, with: oxygenLine.replacingOccurrences(of: "Symbol for oxygen?", with: "Theirs?"))

        func preview(_ choices: ImportChoices) async throws -> ImportPreview {
            try await core.previewImport(package, choices: choices)
        }
        let defaults = try await preview(ImportChoices())
        let update = try XCTUnwrap(defaults.conflictNotes.first)
        XCTAssertEqual(update.noteId, "oxygen")
        XCTAssertEqual(update.conflicts.map(\.field), ["prompt"])
        XCTAssertEqual(update.conflicts.first?.chosen, "learner")
        XCTAssertEqual(update.conflicts.first?.learner.editableHTML, "Mine?")
        XCTAssertEqual(update.conflicts.first?.package.editableHTML, "Theirs?")

        var choices = ImportChoices()
        choices.target = .update(deck)
        choices.conflicts["oxygen", default: [:]]["prompt"] = "package"
        let picked = try await preview(choices)
        XCTAssertEqual(picked.conflictNotes.first?.conflicts.first?.chosen, "package")
        _ = try await core.applyImport(package, choices: choices)
        let saved = try await core.note(key: key)
        XCTAssertEqual(saved["note"]?["prompt"]?.editableHTML, "Theirs?")
    }

    /// A note with the same content under a new ID is a possible rename,
    /// accepted by default; a rejected rename keeps the two notes apart.
    func testReimportRejectedRenameKeepsNotesSeparate() async throws {
        let deck = try await importSample(into: core)
        let package = try samplePackage(in: dir, replacing: oxygenLine, with: oxygenLine.replacingOccurrences(of: "id: oxygen,", with: "id: element-o,"))
        let defaults = try await core.previewImport(package, choices: ImportChoices())
        let rename = try XCTUnwrap(defaults.renames.first)
        XCTAssertEqual([rename.oldNote, rename.newNote], ["oxygen", "element-o"])
        XCTAssertTrue(rename.accepted)

        var choices = ImportChoices()
        choices.target = .update(deck)
        choices.rejectedRenames.insert("element-o")
        let rejected = try await core.previewImport(package, choices: choices)
        XCTAssertEqual(rejected.renames.first?.accepted, false)
        XCTAssertEqual(rejected.missing.map(\.noteId), ["oxygen"], "without the rename the old note is missing")
    }

    /// Media through the server and its object store (SYNC §10): device A
    /// uploads the sample deck's blobs over presigned PUTs; device B
    /// prefetches them (`due_soon`) and device C fetches one on demand.
    /// Needs `TEST_RUNNER_INZA_SYNC_SERVER`; skipped otherwise.
    func testMediaTwoDevicesThroughServer() async throws {
        let server = try testServer()
        let token = try await devToken(server, "ios-media-\(UUID().uuidString)")
        let transport = URLSessionTransport(base: server, token: token)
        func status(_ store: AppCore) async throws -> MediaStatus {
            try await store.mediaStatus()
        }

        // Device A: import, sync events, upload media.
        let deck = try await importSample(into: core)
        // Three assets, two blobs: both sample audio files have the same bytes.
        let pending = try await status(core).pendingUpload
        XCTAssertEqual(pending, 2)
        _ = try await core.run { try $0.sync(http: transport) }
        let upload = try AppCore.decode(MediaSyncReport.self, try await core.run {
            try $0.syncMedia(http: transport, optionsJson: #"{"download":"none"}"#)
        })
        XCTAssertEqual(upload.uploaded + upload.alreadyOnServer, 2, "\(upload)")
        XCTAssertEqual(upload.uploaded, 2, "\(upload)")
        XCTAssertTrue(upload.uploadFailed.isEmpty, "\(upload)")
        let pendingAfter = try await status(core).pendingUpload
        XCTAssertEqual(pendingAfter, 0)

        // Device B: sync events (media missing), then prefetch due soon.
        let b = AppCore(url: dir.appendingPathComponent("b.sqlite"))
        _ = try await b.run { try $0.sync(http: transport) }
        let before = try await status(b)
        XCTAssertEqual(before.missing, 2)
        XCTAssertEqual(before.missingDueSoon, 2)
        let download = try AppCore.decode(MediaSyncReport.self, try await b.run {
            try $0.syncMedia(http: transport, optionsJson: #"{"download":"due_soon"}"#)
        })
        XCTAssertEqual(download.downloaded, 2, "\(download)")
        let missingAfter = try await status(b).missing
        XCTAssertEqual(missingAfter, 0)

        // The sentence audio and the image show as available on B.
        let rows = try await b.search(SearchQuery(deck: deck)).rows
        var shown: [String: MediaInfo] = [:]
        for row in rows {
            for (src, info) in try await b.show(card: row.cardId, back: true).media { shown[src] = info }
        }
        for src in ["assets/audio/watashi-sentence.mp3", "assets/images/jikosyoukai_man.webp"] {
            XCTAssertEqual(shown[src]?.available, true, src)
        }

        // Device C: nothing prefetched; one blob on demand, checked.
        let c = AppCore(url: dir.appendingPathComponent("c.sqlite"))
        _ = try await c.run { try $0.sync(http: transport) }
        let sha = try XCTUnwrap(shown["assets/images/jikosyoukai_man.webp"]?.sha256)
        let bytes = try await c.run { try $0.fetchMedia(http: transport, sha256: sha) }
        XCTAssertNotNil(bytes.flatMap(UIImage.init(data:)))
        let missingOnC = try await status(c).missing
        XCTAssertEqual(missingOnC, 1)
    }

    /// Two devices edit one field differently (SYNC §6.1): the second push
    /// makes a conflict. The conflicts screen's resolution, with a new value
    /// written by the learner, reaches the first device and closes the
    /// conflict on both. Needs `TEST_RUNNER_INZA_SYNC_SERVER`.
    func testConflictResolvedWithNewValueThroughServer() async throws {
        let server = try testServer()
        let token = try await devToken(server, "ios-conflict-\(UUID().uuidString)")
        let transport = URLSessionTransport(base: server, token: token)
        let key = "example/kaishi:oxygen"
        func edit(_ store: AppCore, prompt: String) async throws {
            let view = try await store.note(key: key)
            var note = try XCTUnwrap(view["note"])
            note["prompt"] = [["html": .string(prompt)]]
            try await store.editNote(key: key, note: note)
        }
        func prompt(_ store: AppCore) async throws -> String? {
            try await store.note(key: key)["note"]?["prompt"]?.editableHTML
        }

        _ = try await importSample(into: core)
        _ = try await core.run { try $0.sync(http: transport) }
        let b = AppCore(url: dir.appendingPathComponent("b.sqlite"))
        _ = try await b.run { try $0.sync(http: transport) }

        try await edit(core, prompt: "O?")
        try await edit(b, prompt: "Oxygen symbol?")
        _ = try await core.run { try $0.sync(http: transport) }
        _ = try await b.run { try $0.sync(http: transport) }

        let open = try await b.syncIssues().conflicts
        let conflict = try XCTUnwrap(open.first, "the second edit made a conflict")
        XCTAssertEqual(open.count, 1)
        XCTAssertEqual(conflict.kind, "field")
        let field = try XCTUnwrap(conflict.fields.first { $0.name == "prompt" })
        XCTAssertEqual(field.current.editableHTML, "O?", "the server kept the first push")
        XCTAssertEqual(field.proposed.editableHTML, "Oxygen symbol?")

        var resolution = ConflictResolution()
        XCTAssertFalse(resolution.isComplete(conflict))
        for f in conflict.fields { resolution.picks[f.fieldId] = .current }
        resolution.picks[field.fieldId] = .html(" Symbol of oxygen?\n")
        XCTAssertTrue(resolution.isComplete(conflict))
        try await b.resolve(conflict: conflict.id, resolution)
        _ = try await b.run { try $0.sync(http: transport) }
        _ = try await core.run { try $0.sync(http: transport) }

        for store in [core!, b] {
            let text = try await prompt(store)
            XCTAssertEqual(text, "Symbol of oxygen?")
            let left = try await store.syncIssues().conflicts
            XCTAssertTrue(left.isEmpty, "\(left)")
        }
    }

    func testSampleMediaIsStored() async throws {
        let deck = try await importSample(into: core)
        let rows = try await core.search(SearchQuery(deck: deck)).rows
        var found = false
        for row in rows {
            let shown = try await core.show(card: row.cardId, back: true)
            for info in shown.media.values where info.available {
                let data = await core.media(sha256: info.sha256)
                XCTAssertNotNil(data)
                found = true
            }
        }
        XCTAssertTrue(found, "the sample deck has audio and an image")
    }

    @MainActor
    func testMathLayout() throws {
        let renderer = CoreMathRenderer.shared
        XCTAssertNotNil(renderer.font)
        let layout = try XCTUnwrap(renderer.layout(mathml: "<math><msup><mi>r</mi><mn>2</mn></msup></math>", fontSize: 20))
        XCTAssertGreaterThan(layout.width, 0)
        XCTAssertTrue(layout.items.contains { if case .glyph = $0 { true } else { false } })
    }
}
