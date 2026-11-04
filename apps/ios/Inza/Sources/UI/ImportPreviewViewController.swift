// The import preview (DECK_DESIGN §11 Import and update): the target deck,
// what changes, conflicts side by side with what the last import had
// (learner version by default; per field, per note or all at once; deck
// fields too), notes missing from the package (Keep or Remove), deleted
// notes (Skip or Restore), possible renames (move history or keep
// separate), and a card map for each note type change. Long lists show
// their first 50 rows; the choice for all covers the rest. Each choice
// runs the preview again. Apply writes all of it in one transaction. A
// package the validator refuses lists each problem (the first 100) in a row
// of its own.

import InzaCardView
import UIKit

final class ImportPreviewViewController: ScrollingFormViewController {
    private let package: PreparedPackage
    private let onApplied: (String) -> Void
    private var choices = ImportChoices()
    private var preview: ImportPreview?
    private let applyButton = InzaButton("Import", kind: .solid, size: .lg)
    private var generation = 0
    var core: AppCore = .shared
    /// Keeps the package readable while this screen is open: apply streams
    /// the assets from the package files, not from the prepare.
    private let access: AnyObject?

    init(package: PreparedPackage, holding access: AnyObject? = nil, onApplied: @escaping (String) -> Void) {
        self.package = package
        self.access = access
        self.onApplied = onApplied
        super.init(nibName: nil, bundle: nil)
        title = "Import"
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Reads and validates the package at `url` off the main thread, then
    /// shows its preview over `presenter`. Nothing is written until the
    /// learner applies it; `onApplied` gets the deck ID. `scoped`: a URL
    /// from the document picker, readable only while it is accessed. The
    /// access lasts until the preview closes, since apply reads the asset
    /// files again.
    static func present(packageAt url: URL, scoped: Bool, from presenter: UIViewController,
                        onApplied: @escaping (String) -> Void) {
        let access = scoped ? ScopedAccess(url) : nil
        let reading = UIAlertController(title: "Reading the package…", message: url.lastPathComponent, preferredStyle: .alert)
        presenter.present(reading, animated: true)
        Task { [weak presenter] in
            do {
                let package = try await AppCore.shared.prepareImport(path: url.path)
                reading.dismiss(animated: true) {
                    let preview = ImportPreviewViewController(package: package, holding: access, onApplied: onApplied)
                    let nav = UINavigationController(rootViewController: preview)
                    nav.modalPresentationStyle = .formSheet
                    presenter?.present(nav, animated: true)
                }
            } catch {
                reading.dismiss(animated: true) { presenter.map { ImportProblemsViewController.show(error, from: $0) } }
            }
        }
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.leftBarButtonItem = UIBarButtonItem(systemItem: .cancel, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        applyButton.addAction(UIAction { [weak self] _ in self?.apply() }, for: .primaryActionTriggered)
        refresh()
    }

    /// Runs the preview again under the current choices.
    private func refresh() {
        generation += 1
        let mine = generation
        let choices = choices
        Task {
            do {
                let preview = try await core.previewImport(package, choices: choices)
                guard mine == generation else { return }
                self.preview = preview
                render()
            } catch {
                showError(error, title: "Could not preview the import")
            }
        }
    }

    private func render() {
        guard let p = preview else { return }
        let offset = scroll.contentOffset
        clear()

        column.addArrangedSubview(label(p.packageId, .legend))
        column.addArrangedSubview(label(p.title, .title))
        let target = p.target.candidates.first { $0.id == p.target.deckId }?.title ?? p.target.deckId
        let mode = switch p.target.mode {
        case "update": "Updates your deck “\(target)”."
        case "separate": "Imported as a separate deck."
        default: "A new deck with \(package.noteCount().formatted()) notes."
        }
        column.addArrangedSubview(label(mode, .small))

        if !p.target.candidates.isEmpty {
            let control = segmented(["Update this deck", "Import as a separate deck"], selected: p.target.mode == "update" ? 0 : 1) { [weak self] i in
                let candidate = p.target.candidates[0].id
                self?.choices.target = i == 0 ? .update(candidate) : .separate
            }
            let text = p.target.titleDiffers
                ? "A deck with this ID exists, but its title differs. The decks may be unrelated."
                : "You already have this deck."
            addSection("Deck", [block([label(text, .body), control])])
        }

        let updated = p.updated.filter(\.changes)
        var summary = [
            countRow("Notes added", p.added.count),
            countRow("Notes updated", updated.count),
            countRow("Notes unchanged", p.unchanged.count),
        ]
        var cards = ["\(p.cards.new.count.formatted()) new", "\(p.cards.kept.count.formatted()) kept"]
        if !p.cards.restored.isEmpty { cards.append("\(p.cards.restored.count.formatted()) restored") }
        if !p.cards.archived.isEmpty { cards.append("\(p.cards.archived.count.formatted()) archived") }
        if !p.cards.deleted.isEmpty { cards.append("\(p.cards.deleted.count.formatted()) deleted") }
        summary.append(settingRow("Cards", hint: cards.joined(separator: " · ")))
        let assets = p.assets.added.count + p.assets.replaced.count + p.assets.removed.count
        if assets > 0 {
            var text = ["\(p.assets.added.count) added"]
            if !p.assets.replaced.isEmpty { text.append("\(p.assets.replaced.count) replaced") }
            if !p.assets.removed.isEmpty { text.append("\(p.assets.removed.count) removed") }
            let bytes = (p.assets.added + p.assets.replaced).reduce(0) { $0 + $1.size }
            summary.append(settingRow("Media", hint: text.joined(separator: " · "),
                                      control: label(ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file), .num)))
        }
        if p.target.mode == "update", !p.deckFields.isEmpty {
            summary.append(settingRow("Deck details", hint: "From the package: " + p.deckFields.joined(separator: ", ")))
        }
        addSection("Changes", summary)

        let conflicted = p.conflictNotes
        if !conflicted.isEmpty || !p.deckConflicts.isEmpty {
            let count = conflicted.reduce(p.deckConflicts.count) { $0 + $1.conflicts.count }
            let all = segmented(["All mine", "All package"], selected: nil) { [weak self] i in
                self?.choices.conflicts = [:]
                self?.choices.noteConflicts = [:]
                self?.choices.deckConflicts = [:]
                self?.choices.allConflicts = i == 0 ? "learner" : "package"
            }
            var rows = [settingRow("\(count.formatted()) conflict\(count == 1 ? "" : "s")", hint: "Your edit is kept unless you choose the package.", control: all)]
            if !p.deckConflicts.isEmpty { rows.append(deckConflictRows(p.deckConflicts)) }
            rows += conflicted.prefix(Self.listLimit).map(conflictRows)
            if let more = more(conflicted.count, "notes", hint: "All mine or All package chooses for them; else your edit is kept.") { rows.append(more) }
            addSection("Conflicts · your edit and the package changed the same field", rows)
        }

        if !p.missing.isEmpty {
            var rows: [UIView] = []
            if p.missing.filter({ !$0.remembered }).count > 1 {
                rows.append(settingRow("\(p.missing.count.formatted()) notes", control: segmented(["Keep all", "Remove all"], selected: nil) { [weak self] i in
                    self?.choices.missing = [:]
                    self?.choices.allMissing = i == 0 ? "keep" : "remove"
                }))
            }
            for note in p.missing.prefix(Self.listLimit) {
                rows.append(settingRow(note.noteId, hint: note.remembered ? "Kept in an earlier import" : nil,
                                       control: segmented(["Keep", "Remove"], selected: note.choice == "remove" ? 1 : 0) { [weak self] i in
                    self?.choices.missing[note.noteId] = i == 0 ? "keep" : "remove"
                }))
            }
            if let more = more(p.missing.count, hint: "Keep all or Remove all chooses for them; else they are kept.") { rows.append(more) }
            addSection("Missing from the package · removed notes go to the archive", rows)
        }

        if !p.deleted.isEmpty {
            var rows: [UIView] = []
            if p.deleted.count > 1 {
                rows.append(settingRow("\(p.deleted.count.formatted()) notes", control: segmented(["Skip all", "Restore all"], selected: nil) { [weak self] i in
                    self?.choices.restoreDeleted = i == 1 ? Set(p.deleted) : []
                }))
            }
            rows += p.deleted.prefix(Self.listLimit).map { id in
                settingRow(id, control: segmented(["Skip", "Restore"], selected: choices.restoreDeleted.contains(id) ? 1 : 0) { [weak self] i in
                    if i == 1 { self?.choices.restoreDeleted.insert(id) } else { self?.choices.restoreDeleted.remove(id) }
                })
            }
            if let more = more(p.deleted.count, hint: "Skip all or Restore all chooses for them; else they are skipped.") { rows.append(more) }
            addSection("Notes you deleted · not added back unless you restore them", rows)
        }

        if !p.renames.isEmpty {
            var rows: [UIView] = []
            if p.renames.count > 1 {
                rows.append(settingRow("\(p.renames.count.formatted()) renames", control: segmented(["Move all", "Keep all separate"], selected: nil) { [weak self] i in
                    self?.choices.rejectedRenames = i == 1 ? Set(p.renames.map(\.newNote)) : []
                }))
            }
            rows += p.renames.prefix(Self.listLimit).map { r in
                settingRow("\(r.oldNote) → \(r.newNote)", control: segmented(["Move history", "Keep separate"], selected: r.accepted ? 0 : 1) { [weak self] i in
                    if i == 1 { self?.choices.rejectedRenames.insert(r.newNote) } else { self?.choices.rejectedRenames.remove(r.newNote) }
                })
            }
            if let more = more(p.renames.count, hint: "Move all or Keep all separate chooses for them; else their history moves.") { rows.append(more) }
            addSection("Possible renames · same content, new ID", rows)
        }

        let typeChanges = p.updated.filter { $0.typeChange != nil }
        if !typeChanges.isEmpty {
            var rows = typeChanges.prefix(Self.listLimit).map(typeMapRows)
            if let more = more(typeChanges.count, "notes", hint: "Their cards map by variant.") { rows.append(more) }
            addSection("Note type changes · a mapped card keeps its schedule and history; an answered card with no new card is archived", rows)
        }

        if !p.added.isEmpty {
            var rows = p.added.prefix(8).map { settingRow($0) }
            if p.added.count > 8 { rows.append(settingRow("… and \((p.added.count - 8).formatted()) more")) }
            addSection("Added notes", rows)
        }

        if !updated.isEmpty {
            var rows = updated.prefix(Self.listLimit).map { u in settingRow(u.noteId, hint: Self.summary(of: u)) }
            if let more = more(updated.count) { rows.append(more) }
            addSection("Updated notes", rows)
        }

        column.setCustomSpacing(24, after: column.arrangedSubviews.last!)
        applyButton.setTitle(p.target.mode == "update" ? "Update deck" : "Import deck")
        column.addArrangedSubview(applyButton)
        let note = label("Scheduling and review history never change on import.", .small)
        note.textAlignment = .center
        column.addArrangedSubview(note)
        view.layoutIfNeeded()
        scroll.contentOffset = offset
    }

    /// What an import changes in one note, for the list of updated notes.
    static func summary(of u: ImportPreview.NoteUpdate) -> String {
        var parts: [String] = []
        if !u.packageFields.isEmpty { parts.append(u.packageFields.joined(separator: ", ")) }
        if !u.tagsAdded.isEmpty { parts.append(u.tagsAdded.map { "+\($0)" }.joined(separator: " ")) }
        if !u.tagsRemoved.isEmpty { parts.append(u.tagsRemoved.map { "−\($0)" }.joined(separator: " ")) }
        if let t = u.typeChange { parts.append("type \(t.from) → \(t.to)") }
        if u.personalFilled { parts.append("personal notes filled") }
        if u.restored { parts.append("comes back (it was archived or deleted)") }
        return parts.joined(separator: " · ")
    }

    /// Long lists show this many rows: a row each for thousands of notes
    /// took seconds on the main thread, again after every choice. The
    /// choice for all of them covers the rest.
    static let listLimit = 50

    /// "… and N more" under a list of `count` cut at `listLimit`.
    private func more(_ count: Int, _ noun: String? = nil, hint: String? = nil) -> UIView? {
        guard count > Self.listLimit else { return nil }
        return settingRow("… and \((count - Self.listLimit).formatted()) more" + (noun.map { " \($0)" } ?? ""), hint: hint)
    }

    private func countRow(_ name: String, _ count: Int) -> UIView {
        let value = label(count.formatted(), .num)
        value.textColor = count == 0 ? Palette.ink3 : Palette.ink
        return settingRow(name, control: value)
    }

    /// A segmented choice that runs the preview again on change.
    private func segmented(_ options: [String], selected: Int?, onChange: @escaping (Int) -> Void) -> UISegmentedControl {
        let control = UISegmentedControl(items: options)
        control.selectedSegmentIndex = selected ?? UISegmentedControl.noSegment
        // Equal segments cut "Import as a separate deck" on a phone.
        control.apportionsSegmentWidthsByContent = true
        control.addAction(UIAction { [weak self, weak control] _ in
            guard let control else { return }
            onChange(control.selectedSegmentIndex)
            self?.refresh()
        }, for: .valueChanged)
        return control
    }

    private func block(_ views: [UIView]) -> UIStackView {
        let stack = UIStackView(arrangedSubviews: views)
        stack.axis = .vertical
        stack.alignment = .leading
        stack.spacing = 10
        stack.isLayoutMarginsRelativeArrangement = true
        stack.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0)
        return stack
    }

    /// The conflicts of one note: its ID, a choice for all of them when
    /// there are several, and the versions of each field.
    private func conflictRows(_ note: ImportPreview.NoteUpdate) -> UIView {
        var head: [UIView] = [label(note.noteId, .legendInk, lines: 1), UIView()]
        if note.conflicts.count > 1 {
            let first = note.conflicts[0].chosen
            let same = note.conflicts.allSatisfy { $0.chosen == first }
            head.append(segmented(["All mine", "All package"], selected: same ? (first == "learner" ? 0 : 1) : nil) { [weak self] i in
                self?.choices.conflicts[note.noteId] = nil
                self?.choices.noteConflicts[note.noteId] = i == 0 ? "learner" : "package"
            })
        }
        let top = UIStackView(arrangedSubviews: head)
        top.spacing = 8
        top.alignment = .center
        var views: [UIView] = [top]
        for conflict in note.conflicts {
            views += versions(conflict) { [weak self] choice in
                self?.choices.conflicts[note.noteId, default: [:]][conflict.field] = choice
                self?.refresh()
            }
        }
        if note.mergeInvalid {
            views.append(label("The merged note broke a format rule, so your version is kept.", .small))
        }
        let stack = block(views)
        stack.alignment = .fill
        return stack
    }

    /// The deck fields both sides changed (title, description, language,
    /// license), with the same choice per field.
    private func deckConflictRows(_ conflicts: [ImportPreview.FieldConflict]) -> UIView {
        var views: [UIView] = [label("Deck", .legendInk, lines: 1)]
        for conflict in conflicts {
            views += versions(conflict) { [weak self] choice in
                self?.choices.deckConflicts[conflict.field] = choice
                self?.refresh()
            }
        }
        let stack = block(views)
        stack.alignment = .fill
        return stack
    }

    /// One conflict: the field, what the last import had, and your
    /// version and the package version side by side on a wide screen.
    /// Tap one to keep it.
    private func versions(_ conflict: ImportPreview.FieldConflict, pick: @escaping (String) -> Void) -> [UIView] {
        let wide = traitCollection.horizontalSizeClass == .regular
        let sides = UIStackView(arrangedSubviews: [
            VersionButton(title: "Your version", value: conflict.learner, selected: conflict.chosen == "learner") { _ in pick("learner") },
            VersionButton(title: "Package version", value: conflict.package, selected: conflict.chosen == "package") { _ in pick("package") },
        ])
        sides.axis = wide ? .horizontal : .vertical
        sides.distribution = wide ? .fillEqually : .fill
        sides.spacing = 8
        var views: [UIView] = [UIStackView(arrangedSubviews: [Badge(conflict.field == "*" ? "whole note" : conflict.field), UIView()])]
        if let base = conflict.base, !base.isNull {
            views.append(label("Last import: " + base.display.replacingOccurrences(of: "\n", with: " "), .meta, lines: 3))
        }
        return views + [sides]
    }

    /// A note whose type the package changes: which new card each old card
    /// becomes (DECK §11 Note type changes). Without a choice, cards with
    /// the same variant ID map to each other.
    private func typeMapRows(_ note: ImportPreview.NoteUpdate) -> UIView {
        guard let t = note.typeChange else { return UIView() }
        var views: [UIView] = [label("\(note.noteId) · \(t.from) → \(t.to)", .legendInk)]
        for old in t.oldCards {
            let taken = Set(t.mapping.filter { $0.key != old }.map(\.value))
            let options = t.newCards.map { (value: $0, title: variantName(type: t.to, variant: $0)) } + [(value: "", title: "No card")]
            let select = SelectButton(options: options, selected: t.mapping[old] ?? "", disabled: taken)
            let name = "\(variantName(type: t.from, variant: old)) becomes"
            select.accessibilityLabel = name
            select.onChange = { [weak self] new in
                var map = t.mapping
                map[old] = new.isEmpty ? nil : new
                self?.choices.typeMaps[note.noteId] = map
                self?.refresh()
            }
            views.append(settingRow(name, control: select))
        }
        let stack = block(views)
        stack.alignment = .fill
        return stack
    }

    private func apply() {
        applyButton.isEnabled = false
        let choices = choices
        Task {
            do {
                let deckId = try await core.applyImport(package, choices: choices)
                AppCore.localChange()
                dismiss(animated: true) { self.onApplied(deckId) }
            } catch {
                applyButton.isEnabled = true
                ImportProblemsViewController.show(error, from: self)
            }
        }
    }
}

/// Access to a security-scoped URL (a file or folder from the document
/// picker) for the life of this object.
final class ScopedAccess: @unchecked Sendable {
    private let url: URL
    private let accessing: Bool

    init(_ url: URL) {
        self.url = url
        accessing = url.startAccessingSecurityScopedResource()
    }

    deinit { if accessing { url.stopAccessingSecurityScopedResource() } }
}

/// Why a package was not imported. A package the validator refuses lists
/// each problem (the first 100) in a row of its own: the place (file,
/// note ID, field, line), what is wrong, and the corrected text (DECK §11
/// Validation). Other errors are an alert.
final class ImportProblemsViewController: ScrollingFormViewController {
    private struct Report: Decodable { var problems: [Problem] }

    struct Problem: Decodable {
        var file: String?
        var noteId: String?
        var field: String?
        var line: Int?
        var message: String
        var fix: String?
    }

    private let problems: [Problem]

    init(problems: [Problem]) {
        self.problems = problems
        super.init(nibName: nil, bundle: nil)
        title = "Not imported"
    }

    required init?(coder: NSCoder) { fatalError() }

    /// The problems of a refused package as a sheet over `presenter`; any
    /// other error as an alert.
    static func show(_ error: Error, from presenter: UIViewController) {
        guard case let InzaError.Failed("deck", _, json) = error,
              let problems = try? Card.decoder().decode(Report.self, from: Data(json.utf8)).problems, !problems.isEmpty
        else { return presenter.showError(error, title: "Could not import the package") }
        let nav = UINavigationController(rootViewController: ImportProblemsViewController(problems: problems))
        nav.modalPresentationStyle = .formSheet
        presenter.present(nav, animated: true)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .done, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        let n = problems.count
        let summary = label("The package has \(n.formatted()) problem\(n == 1 ? "" : "s"). Nothing was imported.", .body)
        summary.textColor = Palette.againInk
        column.addArrangedSubview(summary)
        // A row each for thousands of problems held the main thread for
        // minutes: the first ones; fixing them shows the next.
        var rows = problems.prefix(Self.problemLimit).map(Self.row)
        if problems.count > Self.problemLimit {
            rows.append(label("… and \((problems.count - Self.problemLimit).formatted()) more problems. Fix these and import again to see the rest.", .small))
        }
        addSection(nil, rows)
    }

    /// The most problems listed.
    static let problemLimit = 100

    private static func row(_ p: Problem) -> UIView {
        var place = [p.file, p.noteId, p.field].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
        if let line = p.line { place += ":\(line)" }
        var views: [UIView] = []
        if !place.isEmpty {
            let l = label(place, .num)
            l.textColor = Palette.ink3
            views.append(l)
        }
        let message = label(p.message, .small)
        message.textColor = Palette.ink
        views.append(message)
        if let fix = p.fix {
            let f = label(fix, .num)
            f.textColor = Palette.goodInk
            views.append(f)
        }
        let stack = UIStackView(arrangedSubviews: views)
        stack.axis = .vertical
        stack.spacing = 2
        stack.isLayoutMarginsRelativeArrangement = true
        stack.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0)
        stack.isAccessibilityElement = true
        stack.accessibilityLabel = [place, p.message, p.fix.map { "Fix: \($0)" }].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: ". ")
        return stack
    }
}
