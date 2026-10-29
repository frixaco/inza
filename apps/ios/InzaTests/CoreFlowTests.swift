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

    private func importSample() async throws -> String {
        let sample = try XCTUnwrap(Bundle.main.resourceURL?.appendingPathComponent("SampleDeck/kaishi"))
        let package = try prepareImport(path: sample.path)
        XCTAssertEqual(package.deckId(), "example/kaishi")
        let previewJSON = try await core.run { try $0.previewImport(package: package, choicesJson: ImportChoices().json) }
        let preview = try AppCore.decode(ImportPreview.self, previewJSON)
        XCTAssertEqual(preview.target.mode, "new")
        XCTAssertEqual(preview.added.count, 6)
        XCTAssertTrue(preview.missing.isEmpty)
        let reportJSON = try await core.run { try $0.applyImport(package: package, choicesJson: ImportChoices().json) }
        return try AppCore.decode(ImportReport.self, reportJSON).deckId
    }

    func testImportStudyAnswerUndo() async throws {
        let deck = try await importSample()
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
        XCTAssertNotNil(label)
        _ = try await core.undo()
        let again = try await core.queue(decks: [deck])
        XCTAssertEqual(again.counts.new, 7)
    }

    /// Re-import without one note: the preview lists it as missing (Keep by
    /// default); the app's Remove choice archives it.
    func testReimportMissingNoteRemove() async throws {
        let deck = try await importSample()
        let sample = try XCTUnwrap(Bundle.main.resourceURL?.appendingPathComponent("SampleDeck/kaishi"))
        let copy = dir.appendingPathComponent("kaishi", isDirectory: true)
        try FileManager.default.copyItem(at: sample, to: copy)
        let notes = copy.appendingPathComponent("notes/0001-0250.yaml")
        let yaml = try String(contentsOf: notes, encoding: .utf8)
        let without = yaml.replacingOccurrences(
            of: "  - {id: oxygen, type: prompt_response, prompt: \"Symbol for oxygen?\", answer: O}\n", with: "")
        XCTAssertNotEqual(without, yaml)
        try without.write(to: notes, atomically: true, encoding: .utf8)

        let package = try prepareImport(path: copy.path)
        let defaults = try AppCore.decode(ImportPreview.self, try await core.run {
            try $0.previewImport(package: package, choicesJson: ImportChoices().json)
        })
        XCTAssertEqual(defaults.target.mode, "update")
        XCTAssertEqual(defaults.missing.map(\.noteId), ["oxygen"])
        XCTAssertEqual(defaults.missing.first?.choice, "keep")

        var choices = ImportChoices()
        choices.target = .update(deck)
        choices.missing["oxygen"] = "remove"
        let removing = try AppCore.decode(ImportPreview.self, try await core.run { [json = choices.json] in
            try $0.previewImport(package: package, choicesJson: json)
        })
        XCTAssertEqual(removing.missing.first?.choice, "remove")
        _ = try await core.run { [json = choices.json] in try $0.applyImport(package: package, choicesJson: json) }
        let queue = try await core.queue(decks: [deck])
        XCTAssertEqual(queue.counts.new, 6)
    }

    /// A copy of the sample deck with one line of its notes file replaced.
    private func samplePackage(replacing line: String, with new: String) throws -> PreparedPackage {
        let sample = try XCTUnwrap(Bundle.main.resourceURL?.appendingPathComponent("SampleDeck/kaishi"))
        let copy = dir.appendingPathComponent("kaishi-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.copyItem(at: sample, to: copy)
        let notes = copy.appendingPathComponent("notes/0001-0250.yaml")
        let yaml = try String(contentsOf: notes, encoding: .utf8)
        let changed = yaml.replacingOccurrences(of: line, with: new)
        XCTAssertNotEqual(changed, yaml)
        try changed.write(to: notes, atomically: true, encoding: .utf8)
        return try prepareImport(path: copy.path)
    }

    private static let oxygen = "  - {id: oxygen, type: prompt_response, prompt: \"Symbol for oxygen?\", answer: O}\n"

    /// The learner and the package change one field: the preview shows a
    /// conflict with the learner version chosen; the package pick wins.
    func testReimportConflictTakesPackageWhenChosen() async throws {
        let deck = try await importSample()
        let key = "example/kaishi:oxygen"
        let view = try await core.call("note", ["key": key], as: JSONValue.self)
        var note = try XCTUnwrap(view["note"])
        note["prompt"] = [["html": "Mine?"]]
        try await core.perform("edit_note", ["key": key, "note": note])
        let package = try samplePackage(replacing: Self.oxygen, with: Self.oxygen.replacingOccurrences(of: "Symbol for oxygen?", with: "Theirs?"))

        func preview(_ choices: ImportChoices) async throws -> ImportPreview {
            try AppCore.decode(ImportPreview.self, try await core.run { [json = choices.json] in
                try $0.previewImport(package: package, choicesJson: json)
            })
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
        _ = try await core.run { [json = choices.json] in try $0.applyImport(package: package, choicesJson: json) }
        let saved = try await core.call("note", ["key": key], as: JSONValue.self)
        XCTAssertEqual(saved["note"]?["prompt"]?.editableHTML, "Theirs?")
    }

    /// A note with the same content under a new ID is a possible rename,
    /// accepted by default; a rejected rename keeps the two notes apart.
    func testReimportRejectedRenameKeepsNotesSeparate() async throws {
        let deck = try await importSample()
        let package = try samplePackage(replacing: Self.oxygen, with: Self.oxygen.replacingOccurrences(of: "id: oxygen,", with: "id: element-o,"))
        let defaults = try AppCore.decode(ImportPreview.self, try await core.run {
            try $0.previewImport(package: package, choicesJson: ImportChoices().json)
        })
        let rename = try XCTUnwrap(defaults.renames.first)
        XCTAssertEqual([rename.oldNote, rename.newNote], ["oxygen", "element-o"])
        XCTAssertTrue(rename.accepted)

        var choices = ImportChoices()
        choices.target = .update(deck)
        choices.rejectedRenames.insert("element-o")
        let rejected = try AppCore.decode(ImportPreview.self, try await core.run { [json = choices.json] in
            try $0.previewImport(package: package, choicesJson: json)
        })
        XCTAssertEqual(rejected.renames.first?.accepted, false)
        XCTAssertEqual(rejected.missing.map(\.noteId), ["oxygen"], "without the rename the old note is missing")
    }

    /// Two devices of one account through a development server: needs
    /// `TEST_RUNNER_INZA_SYNC_SERVER=http://localhost:8080` (a server with the
    /// dev issuer); skipped otherwise.
    func testSyncTwoDevicesThroughServer() async throws {
        guard let server = ProcessInfo.processInfo.environment["INZA_SYNC_SERVER"].flatMap(URL.init(string:)) else {
            throw XCTSkip("set INZA_SYNC_SERVER to run against a server")
        }
        let (token, _) = try await DevIssuerAuth(subject: "ios-test-\(UUID().uuidString)").token(server: server)
        let transport = URLSessionTransport(base: server, token: token)

        let deck = try await importSample()
        let first = try await core.queue(decks: [deck]).main[0]
        _ = try await core.answer(card: first.cardId, grade: 3, durationMs: 1000, decks: [deck])
        let pushed = try await core.run { try $0.sync(http: transport) }
        XCTAssertTrue(pushed.done)
        XCTAssertEqual(pushed.unacked, 0)

        let other = AppCore(url: dir.appendingPathComponent("other.sqlite"))
        let pulled = try await other.run { try $0.sync(http: transport) }
        XCTAssertTrue(pulled.done)
        let decks = try await other.decks()
        XCTAssertEqual(decks.map(\.title), ["Kaishi 1.5k"])
        let counts = try await other.queue(decks: [deck]).counts
        XCTAssertEqual(counts.new, 6, "the review from the first device reached the second")
        XCTAssertEqual(counts.learning, 1)
    }

    /// Media through the server and its object store (SYNC §10): device A
    /// uploads the sample deck's blobs over presigned PUTs; device B
    /// prefetches them (`due_soon`) and device C fetches one on demand.
    /// Needs `TEST_RUNNER_INZA_SYNC_SERVER`; skipped otherwise.
    func testMediaTwoDevicesThroughServer() async throws {
        guard let server = ProcessInfo.processInfo.environment["INZA_SYNC_SERVER"].flatMap(URL.init(string:)) else {
            throw XCTSkip("set INZA_SYNC_SERVER to run against a server")
        }
        let (token, _) = try await DevIssuerAuth(subject: "ios-media-\(UUID().uuidString)").token(server: server)
        let transport = URLSessionTransport(base: server, token: token)
        func status(_ store: AppCore) async throws -> MediaStatus {
            try AppCore.decode(MediaStatus.self, try await store.run { try $0.mediaStatus() })
        }

        // Device A: import, sync events, upload media.
        let deck = try await importSample()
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
        let rows = try await b.call("search", ["query": ["deck": deck]], as: [CardRow].self)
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
        guard let server = ProcessInfo.processInfo.environment["INZA_SYNC_SERVER"].flatMap(URL.init(string:)) else {
            throw XCTSkip("set INZA_SYNC_SERVER to run against a server")
        }
        let (token, _) = try await DevIssuerAuth(subject: "ios-conflict-\(UUID().uuidString)").token(server: server)
        let transport = URLSessionTransport(base: server, token: token)
        let key = "example/kaishi:oxygen"
        func edit(_ store: AppCore, prompt: String) async throws {
            let view = try await store.call("note", ["key": key], as: JSONValue.self)
            var note = try XCTUnwrap(view["note"])
            note["prompt"] = [["html": .string(prompt)]]
            try await store.perform("edit_note", ["key": key, "note": note])
        }
        func prompt(_ store: AppCore) async throws -> String? {
            try await store.call("note", ["key": key], as: JSONValue.self)["note"]?["prompt"]?.editableHTML
        }
        struct Issues: Decodable { var conflicts: [ConflictEntry] }

        _ = try await importSample()
        _ = try await core.run { try $0.sync(http: transport) }
        let b = AppCore(url: dir.appendingPathComponent("b.sqlite"))
        _ = try await b.run { try $0.sync(http: transport) }

        try await edit(core, prompt: "O?")
        try await edit(b, prompt: "Oxygen symbol?")
        _ = try await core.run { try $0.sync(http: transport) }
        _ = try await b.run { try $0.sync(http: transport) }

        let open = try await b.call("issues", as: Issues.self).conflicts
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
        try await b.perform("resolve_conflict", resolution.arguments(id: conflict.id))
        _ = try await b.run { try $0.sync(http: transport) }
        _ = try await core.run { try $0.sync(http: transport) }

        for store in [core!, b] {
            let text = try await prompt(store)
            XCTAssertEqual(text, "Symbol of oxygen?")
            let left = try await store.call("issues", as: Issues.self).conflicts
            XCTAssertTrue(left.isEmpty, "\(left)")
        }
    }

    func testTokenIsInTheKeychain() {
        let saved = SyncSettings.token
        defer { SyncSettings.token = saved }
        let expires = Date(timeIntervalSince1970: 2_000_000_000)
        SyncSettings.token = ("test-token", expires)
        XCTAssertEqual(SyncSettings.token?.token, "test-token")
        XCTAssertEqual(SyncSettings.token?.expires, expires)
        XCTAssertNil(UserDefaults.standard.object(forKey: "sync.token"))
        SyncSettings.token = nil
        XCTAssertNil(SyncSettings.token)
    }

    func testSampleMediaIsStored() async throws {
        let deck = try await importSample()
        let rows = try await core.call("search", ["query": ["deck": deck]], as: [CardRow].self)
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
    func testMathLayoutAndTypedCompare() throws {
        let renderer = CoreMathRenderer.shared
        XCTAssertNotNil(renderer.font)
        let layout = try XCTUnwrap(renderer.layout(mathml: "<math><msup><mi>r</mi><mn>2</mn></msup></math>", fontSize: 20))
        XCTAssertGreaterThan(layout.width, 0)
        XCTAssertTrue(layout.items.contains { if case .glyph = $0 { true } else { false } })

        let same = try XCTUnwrap(CoreTyped.compare(typed: " der Tisch ", expected: "der Tisch"))
        XCTAssertTrue(same.correct)
        let wrong = try XCTUnwrap(CoreTyped.compare(typed: "die Tisch", expected: "der Tisch"))
        XCTAssertFalse(wrong.correct)
        XCTAssertTrue(wrong.segments.contains { $0.kind == .missing })
    }
}
