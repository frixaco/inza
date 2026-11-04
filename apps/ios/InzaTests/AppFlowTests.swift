// The app's own logic on the real core: Browse paging, deck options, the
// archive, deleting a deck, export, the import choices it sends, the
// editor's errors, and the time zone setting.

import InzaCardView
import UIKit
import XCTest
@testable import Inza

@MainActor
final class AppFlowTests: XCTestCase {
    private var dir: URL!
    private var core: AppCore!

    override func setUp() async throws {
        dir = try temporaryDirectory()
        core = makeCore(in: dir)
        _ = try await importSample(into: core)
    }

    override func tearDown() async throws {
        core = nil
        try? FileManager.default.removeItem(at: dir)
    }

    private func deck(_ id: String) async throws -> DeckInfo {
        let decks = try await core.decks()
        return try XCTUnwrap(decks.first { $0.id == id })
    }

    /// The sample deck again, as a second deck.
    private func importSeparateCopy() async throws -> String {
        var choices = ImportChoices()
        choices.target = .separate
        let id = try await importSample(into: core, choices: choices)
        XCTAssertNotEqual(id, "example/kaishi")
        return id
    }

    // MARK: Browse

    /// Browse has a row for every match and reads them a page at a time:
    /// a row past the first page shows its own card once its page loads.
    func testBrowseLoadsPagesAsItScrolls() async throws {
        let deck = try await importDeck(at: try writeDeck(in: dir, id: "browse/paged", title: "Paged", count: 450), into: core)
        let browse = BrowseViewController(deckId: deck)
        browse.core = core
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
        window.windowScene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        window.rootViewController = UINavigationController(rootViewController: browse)
        window.isHidden = false
        defer { window.isHidden = true }
        let list = try XCTUnwrap(browse.collectionView)
        await eventually("the first page", timeout: 10) { !browse.loading && list.numberOfItems(inSection: 0) == 450 }

        let item = IndexPath(item: 437, section: 0)
        list.scrollToItem(at: item, at: .centeredVertically, animated: false)
        list.layoutIfNeeded()
        await eventually("the page of item 437", timeout: 10) { !browse.loading }
        list.layoutIfNeeded()
        let expected = try await core.search(SearchQuery(deck: deck, offset: item.item, limit: 1)).rows[0].sortField
        let texts = try XCTUnwrap(list.cellForItem(at: item)).contentView.labels.compactMap(\.text)
        XCTAssertTrue(texts.contains(expected), "\(texts) shows \(expected)")
    }

    // MARK: Deck options

    /// Two decks share a preset; Separate gives one its own copy, so a
    /// change applies to that deck only.
    func testSeparateOptionsChangeOneDeckOnly() async throws {
        let copy = try await importSeparateCopy()
        let first = try await deck("example/kaishi")
        let second = try await deck(copy)
        XCTAssertEqual(first.preset, second.preset, "imports share the default preset")

        let shared = try await core.preset(deck: copy)
        let id = try await core.separatePreset(shared, for: second)
        XCTAssertEqual(id, "deck-\(copy)")
        XCTAssertFalse(id.contains(":"), "an ID has no colon (DECK §5)")
        var own = try await core.preset(deck: copy)
        XCTAssertEqual(own.id, id)
        XCTAssertEqual(own.name, second.title)
        XCTAssertEqual(own["new_per_day"], shared["new_per_day"], "the copy starts from the shared values")
        own["new_per_day"] = 2
        try await core.setPreset(own)

        let mine = try await core.queue(decks: [copy]).counts.new
        let other = try await core.queue(decks: ["example/kaishi"]).counts.new
        XCTAssertEqual(mine, 2)
        XCTAssertEqual(other, 7)
    }

    /// A save sends back the fields the screen does not edit (FSRS
    /// parameters, order) unchanged.
    func testPresetSaveKeepsFieldsTheScreenDoesNotEdit() async throws {
        var p = try await core.preset(deck: "example/kaishi")
        let before = p.raw
        p["leech_threshold"] = 3
        try await core.setPreset(p)
        let after = try await core.preset(deck: "example/kaishi").raw
        XCTAssertEqual(after["preset"]?["leech_threshold"], 3)
        var expected = before
        expected["preset"]?["leech_threshold"] = 3
        XCTAssertEqual(after, expected)
    }

    // MARK: Archive

    /// A note that a re-import removed is in the archive under its deck;
    /// Restore brings its card back to study.
    func testRemovedNoteIsArchivedAndRestores() async throws {
        let package = try samplePackage(in: dir, replacing: oxygenLine, with: "")
        var choices = ImportChoices()
        choices.allMissing = "remove"
        _ = try await core.applyImport(package, choices: choices)
        let newBefore = try await core.queue(decks: ["example/kaishi"]).counts.new
        XCTAssertEqual(newBefore, 6)

        let archive = try await ArchiveViewController.load(core)
        XCTAssertEqual(archive.decks.map(\.id), [])
        XCTAssertEqual(archive.notes.map(\.deck.id), ["example/kaishi"])
        let note = try XCTUnwrap(archive.notes.first?.notes.first)
        XCTAssertEqual(note["note_id"], "oxygen")
        XCTAssertEqual(ArchiveViewController.preview(note["note"] ?? .null), "Symbol for oxygen?")

        try await core.restoreNote(key: note["key"]?.string ?? "")
        let newAfter = try await core.queue(decks: ["example/kaishi"]).counts.new
        XCTAssertEqual(newAfter, 7)
        let left = try await ArchiveViewController.load(core)
        XCTAssertTrue(left.isEmpty)
    }

    /// An archived deck leaves study and counts and is in the archive;
    /// Restore brings it back with its cards.
    func testArchivedDeckRestores() async throws {
        try await core.archiveDeck("example/kaishi")
        let archived = try await deck("example/kaishi")
        XCTAssertEqual(archived.status, "archived")
        let all = try await core.queue(decks: []).counts.total
        XCTAssertEqual(all, 0, "an archived deck is not in study")
        let archive = try await ArchiveViewController.load(core)
        XCTAssertEqual(archive.decks.map(\.id), ["example/kaishi"])

        try await core.restoreDeck("example/kaishi")
        let back = try await core.queue(decks: []).counts.new
        XCTAssertEqual(back, 7)
    }

    /// A deleted deck leaves the deck list, study and the archive; its
    /// answered card does not come back to study.
    func testDeletedDeckLeavesTheListAndTheArchive() async throws {
        let copy = try await importSeparateCopy()
        let card = try await core.queue(decks: [copy]).main[0].cardId
        _ = try await core.answer(card: card, grade: 3, durationMs: 1000, decks: [copy])
        try await core.deleteDeck(copy)
        let rows = try await DeckListViewController.rows(core)
        XCTAssertEqual(rows.map(\.deck.id), ["example/kaishi"])
        let archive = try await ArchiveViewController.load(core)
        XCTAssertTrue(archive.isEmpty, "\(archive.decks.map(\.id)) \(archive.notes.map(\.deck.id))")
        let all = try await core.queue(decks: []).counts
        let other = try await core.queue(decks: ["example/kaishi"]).counts
        XCTAssertEqual(all, other, "only the other deck is in study")
    }

    // MARK: Export

    /// Export writes the stored deck as a package with every ID kept; the
    /// learner's `personal` goes in only when chosen (DECK §11).
    func testExportKeepsIDsAndPersonalOnlyWhenChosen() async throws {
        let key = "example/kaishi:oxygen"
        let view = try await core.note(key: key)
        var note = try XCTUnwrap(view["note"])
        note["prompt"] = [["html": "Edited before the export?"]]
        note["personal"] = [["html": "O as in oxygen"]]
        try await core.editNote(key: key, note: note)
        let cards = Set(try await core.search(SearchQuery(deck: "example/kaishi")).rows.map { "\($0.noteKey) \($0.variant)" })
        XCTAssertEqual(cards.count, 7)

        for personal in [false, true] {
            let zip = dir.appendingPathComponent("export-\(personal).zip")
            try await core.exportZip(deck: "example/kaishi", includePersonal: personal, to: zip)
            let other = makeCore(in: dir, name: "other-\(personal).sqlite")
            let deck = try await other.applyImport(try prepareImport(path: zip.path))
            XCTAssertEqual(deck, "example/kaishi")
            let imported = Set(try await other.search(SearchQuery(deck: deck)).rows.map { "\($0.noteKey) \($0.variant)" })
            XCTAssertEqual(imported, cards, "every note and card ID kept")
            let saved = try await other.note(key: key)["note"]
            XCTAssertEqual(saved?["prompt"]?.editableHTML, "Edited before the export?", "the stored deck, not the package")
            XCTAssertEqual(saved?["personal"]?.editableHTML, personal ? "O as in oxygen" : nil)
        }

        // A failed export leaves no file behind, also not a partial one.
        let failed = dir.appendingPathComponent("missing.zip")
        do {
            try await core.exportZip(deck: "no/such-deck", includePersonal: false, to: failed)
            XCTFail("exported a deck that does not exist")
        } catch {}
        let left = try FileManager.default.contentsOfDirectory(atPath: dir.path).filter { $0.hasPrefix("missing") }
        XCTAssertEqual(left, [])
    }

    func testNotePreviewStripsMarkup() {
        XCTAssertEqual(ArchiveViewController.preview(["text": [["html": "In Rust, <span data-cloze=\"c1\">one</span> &amp; two"]]]), "In Rust, one & two")
        XCTAssertEqual(ArchiveViewController.preview(["prompt": "<p>Q?</p>"]), "Q?")
        XCTAssertEqual(ArchiveViewController.preview(["image": ["src": "x"]]), "")
    }

    // MARK: Import choices

    /// A note the learner deleted is not added back by default; the
    /// preview's Restore choice brings it back.
    func testDeletedNoteComesBackOnlyWhenRestored() async throws {
        try await core.deleteNote(key: "example/kaishi:oxygen")
        let package = try prepareImport(path: try sampleDeckURL.path)
        let preview = try await core.previewImport(package, choices: ImportChoices())
        XCTAssertEqual(preview.deleted, ["oxygen"])
        _ = try await core.applyImport(package)
        let skipped = try await core.queue(decks: ["example/kaishi"]).counts.new
        XCTAssertEqual(skipped, 6)

        var choices = ImportChoices()
        choices.restoreDeleted.insert("oxygen")
        // The preview screen draws the Skip/Restore row from `deleted`:
        // after Restore it must still be there to switch back to Skip.
        let chosen = try await core.previewImport(package, choices: choices)
        XCTAssertEqual(chosen.deleted, ["oxygen"])
        _ = try await core.applyImport(package, choices: choices)
        let restored = try await core.queue(decks: ["example/kaishi"]).counts.new
        XCTAssertEqual(restored, 7)
    }

    /// Browse actions on several cards: reposition puts the chosen new
    /// cards first, in the order asked; forget makes a reviewed card new
    /// again and keeps its history unless the counts are reset.
    func testRepositionAndForgetChosenCards() async throws {
        let before = try await core.queue(decks: []).main.map(\.cardId)
        let chosen = [before[4], before[2]]
        try await core.reposition(cards: chosen, RepositionSpec(start: 0, step: 1, randomize: false, seed: 0, shiftExisting: true))
        let after = try await core.queue(decks: []).main.map(\.cardId)
        XCTAssertEqual(Array(after.prefix(2)), [before[2], before[4]], "the chosen cards come first, in their old order")

        let card = before[0]
        _ = try await core.answer(card: card, grade: 4, durationMs: 1000, decks: [])
        try await core.forget(cards: [card], resetCounts: false)
        var row = try await core.search(SearchQuery(state: "new")).rows.first { $0.cardId == card }
        XCTAssertEqual(row?.reps, 1, "the history stays")
        try await core.forget(cards: [card], resetCounts: true)
        row = try await core.search(SearchQuery(state: "new")).rows.first { $0.cardId == card }
        XCTAssertEqual(row?.reps, 0)
    }

    /// A deck with the same ID but another title: the preview warns and
    /// defaults to a separate deck.
    func testSameIDOtherTitleDefaultsToSeparate() async throws {
        try await core.renameDeck("example/kaishi", to: "My Japanese")
        let package = try prepareImport(path: try sampleDeckURL.path)
        let preview = try await core.previewImport(package, choices: ImportChoices())
        XCTAssertTrue(preview.target.titleDiffers)
        XCTAssertEqual(preview.target.mode, "separate")
        XCTAssertEqual(preview.target.candidates.map(\.id), ["example/kaishi"])
        var choices = ImportChoices()
        choices.target = .update("example/kaishi")
        let update = try await core.previewImport(package, choices: choices)
        XCTAssertEqual(update.target.mode, "update")
    }

    /// The learner's edit wins by default; "All package" takes every
    /// package version.
    func testAllPackageChoiceTakesThePackageVersions() async throws {
        let key = "example/kaishi:oxygen"
        let view = try await core.note(key: key)
        var note = try XCTUnwrap(view["note"])
        note["prompt"] = [["html": "Mine?"]]
        try await core.editNote(key: key, note: note)
        let package = try samplePackage(in: dir, replacing: oxygenLine, with: oxygenLine.replacingOccurrences(of: "Symbol for oxygen?", with: "Theirs?"))
        var choices = ImportChoices()
        choices.allConflicts = "package"
        let preview = try await core.previewImport(package, choices: choices)
        XCTAssertEqual(preview.conflictNotes.first?.conflicts.first?.chosen, "package")
        _ = try await core.applyImport(package, choices: choices)
        let saved = try await core.note(key: key)
        XCTAssertEqual(saved["note"]?["prompt"]?.editableHTML, "Theirs?")
    }

    /// "All package" for one note takes the package version of each of
    /// its conflicting fields, and only of that note.
    func testNoteChoiceTakesEveryConflictOfTheNote() async throws {
        let key = "example/kaishi:oxygen"
        let view = try await core.note(key: key)
        var note = try XCTUnwrap(view["note"])
        note["prompt"] = [["html": "Mine?"]]
        note["answer"] = [["html": "Mine"]]
        try await core.editNote(key: key, note: note)
        let package = try samplePackage(in: dir, replacing: oxygenLine,
                                        with: "  - {id: oxygen, type: prompt_response, prompt: \"Theirs?\", answer: Theirs}\n")
        var choices = ImportChoices()
        choices.noteConflicts["oxygen"] = "package"
        let preview = try await core.previewImport(package, choices: choices)
        let conflicts = try XCTUnwrap(preview.conflictNotes.first { $0.noteId == "oxygen" }).conflicts
        XCTAssertEqual(conflicts.map(\.field).sorted(), ["answer", "prompt"])
        XCTAssertEqual(conflicts.map(\.chosen), ["package", "package"])
        XCTAssertTrue(preview.updated.first { $0.noteId == "oxygen" }?.changes == true, "a package choice changes the note")
        _ = try await core.applyImport(package, choices: choices)
        let saved = try await core.note(key: key)
        XCTAssertEqual(saved["note"]?["prompt"]?.editableHTML, "Theirs?")
        XCTAssertEqual(saved["note"]?["answer"]?.editableHTML, "Theirs")
    }

    /// A note type change lists the old and new cards; mapping the old
    /// forward card to the new cloze card moves its history there.
    func testTypeMapMovesTheHistoryToTheChosenCard() async throws {
        let old = "example/kaishi:oxygen:"
        _ = try await core.answer(card: old, grade: 3, durationMs: 1000, decks: [])
        let package = try samplePackage(in: dir, replacing: oxygenLine,
                                        with: "  - {id: oxygen, type: cloze, text: '<span data-cloze=\"c1\">O</span> is oxygen.'}\n")
        let preview = try await core.previewImport(package, choices: ImportChoices())
        let change = try XCTUnwrap(preview.updated.first { $0.noteId == "oxygen" }?.typeChange)
        XCTAssertEqual(change.oldCards, [""])
        XCTAssertEqual(change.newCards, ["c1"])
        XCTAssertEqual(change.mapping, [:], "no equal variant IDs: unmapped by default")
        XCTAssertEqual(variantName(type: change.from, variant: ""), "Forward card")
        XCTAssertEqual(variantName(type: change.to, variant: "c1"), "Cloze c1")

        var choices = ImportChoices()
        choices.typeMaps["oxygen"] = ["": "c1"]
        let mapped = try await core.previewImport(package, choices: choices)
        XCTAssertEqual(mapped.updated.first { $0.noteId == "oxygen" }?.typeChange?.mapping, ["": "c1"])
        _ = try await core.applyImport(package, choices: choices)
        let rows = try await core.search(SearchQuery(deck: "example/kaishi", text: "oxygen")).rows
        let cloze = try XCTUnwrap(rows.first { $0.cardId == "example/kaishi:oxygen:c1" })
        XCTAssertEqual(cloze.reps, 1, "the answer moved to the cloze card")
    }

    // MARK: Editor

    /// An edit the core refuses shows the problem and its fix; the note
    /// stays as it was.
    func testInvalidEditShowsTheFix() async throws {
        let key = "example/kaishi:oxygen"
        let view = try await core.note(key: key)
        let note = try XCTUnwrap(view["note"])
        var draft = NoteDraft(note: note)
        draft.html[.init(field: "prompt", part: 0)] = #"<span class="big">Symbol?</span>"#
        do {
            try await core.editNote(key: key, note: draft.result())
            XCTFail("the core took a class attribute")
        } catch {
            let text = describe(error)
            XCTAssertTrue(text.contains("class"), text)
            XCTAssertTrue(text.contains("Fix:"), text)
        }
        let saved = try await core.note(key: key)
        XCTAssertEqual(saved["note"]?["prompt"]?.editableHTML, "Symbol for oxygen?")
    }

    /// Tags as typed: spaces or commas; an empty field removes them all.
    func testEditorTags() async throws {
        let key = "example/kaishi:kaishi-0002-私"
        let view = try await core.note(key: key)
        let note = try XCTUnwrap(view["note"])
        var draft = NoteDraft(note: note)
        draft.tags = "jlpt/n5, pronoun  core"
        try await core.editNote(key: key, note: draft.result())
        let tagged = try await core.note(key: key)
        XCTAssertEqual(Set(tagged["note"]?["tags"]?.array?.compactMap(\.string) ?? []), ["jlpt/n5", "pronoun", "core"])
        draft = NoteDraft(note: tagged["note"] ?? .null)
        draft.tags = " "
        try await core.editNote(key: key, note: draft.result())
        let cleared = try await core.note(key: key)
        XCTAssertEqual(cleared["note"]?["tags"]?.array ?? [], [])
    }

    // MARK: Time zone

    func testTimeZoneSearch() {
        let all = ["Asia/Tashkent", "America/New_York", "Europe/Berlin", "America/Argentina/Buenos_Aires"]
        XCTAssertEqual(TimeZonePickerViewController.sections(query: "tash", device: "Europe/Berlin", all: all).flatMap(\.zones), ["Asia/Tashkent"])
        XCTAssertEqual(TimeZonePickerViewController.sections(query: "new york", device: "Europe/Berlin", all: all).flatMap(\.zones), ["America/New_York"])
        XCTAssertEqual(TimeZonePickerViewController.sections(query: "buenos aires", device: "Europe/Berlin", all: all).flatMap(\.zones),
                       ["America/Argentina/Buenos_Aires"])
        let full = TimeZonePickerViewController.sections(query: "", device: "Europe/Berlin", all: all)
        XCTAssertEqual(full.first?.zones, ["Europe/Berlin"], "this device first")
        XCTAssertEqual(full[1].zones, ["UTC"])
        XCTAssertEqual(full.flatMap(\.zones).count, all.count + 2)
    }

    func testTimeZoneOffset() {
        let winter = Date(timeIntervalSince1970: 1_767_225_600) // 2026-01-01
        XCTAssertEqual(TimeZonePickerViewController.offset("Asia/Tashkent", at: winter), "UTC+5")
        XCTAssertEqual(TimeZonePickerViewController.offset("Asia/Kolkata", at: winter), "UTC+5:30")
        XCTAssertEqual(TimeZonePickerViewController.offset("America/St_Johns", at: winter), "UTC−3:30")
        XCTAssertEqual(TimeZonePickerViewController.offset("UTC", at: winter), "UTC")
    }

    /// Settings saves the time zone with the other fields unchanged, and
    /// the core reads the new zone back.
    func testTimeZoneSaveKeepsOtherSettings() async throws {
        var settings = try await core.userSettings()
        settings.typedAnswers = false
        settings.dayStartHour = 6
        try await core.setUserSettings(settings)
        settings = try await core.userSettings()
        settings.timezone = "Asia/Tashkent"
        try await core.setUserSettings(settings)
        let saved = try await core.userSettings()
        XCTAssertEqual(saved.timezone, "Asia/Tashkent")
        XCTAssertEqual(saved.dayStartHour, 6)
        XCTAssertFalse(saved.typedAnswers)
    }

    /// The study settings of every deck: learn ahead, limits over all
    /// decks (empty: none) and spread reviews reach the core, and a new
    /// limit caps the queue.
    func testStudySettingsOverAllDecks() async throws {
        var settings = try await core.userSettings()
        XCTAssertNil(settings.newPerDay)
        settings.learnAheadMins = 45
        settings.newPerDay = 2
        settings.loadBalancing = false
        try await core.setUserSettings(settings)
        settings = try await core.userSettings()
        XCTAssertEqual(settings.learnAheadMins, 45)
        XCTAssertEqual(settings.newPerDay, 2)
        XCTAssertFalse(settings.loadBalancing)
        let capped = try await core.queue(decks: []).counts.new
        XCTAssertEqual(capped, 2)
        settings.newPerDay = nil
        try await core.setUserSettings(settings)
        let all = try await core.queue(decks: []).counts.new
        XCTAssertEqual(all, 7)
    }
}

private extension UIView {
    /// The labels in this view and its subviews.
    var labels: [UILabel] { ((self as? UILabel).map { [$0] } ?? []) + subviews.flatMap(\.labels) }
}
