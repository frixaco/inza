// The import preview (DECK_DESIGN §11 Import and update): the target deck,
// what changes, conflicts side by side (learner version by default), notes
// missing from the package (Keep or Remove), deleted notes (Skip or
// Restore), and possible renames (move history or keep separate). Each
// choice runs the preview again. Apply writes all of it in one transaction.

import InzaCardView
import UIKit

final class ImportPreviewViewController: ScrollingFormViewController {
    private let package: PreparedPackage
    private let onApplied: (String) -> Void
    private var choices = ImportChoices()
    private var preview: ImportPreview?
    private let applyButton = InzaButton("Import", kind: .solid, size: .lg)
    private var generation = 0

    init(package: PreparedPackage, onApplied: @escaping (String) -> Void) {
        self.package = package
        self.onApplied = onApplied
        super.init(nibName: nil, bundle: nil)
        title = "Import"
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Reads and validates the package at `url` off the main thread, then
    /// shows its preview over `presenter`. Nothing is written until the
    /// learner applies it; `onApplied` gets the deck ID. `scoped`: a URL
    /// from the document picker, readable only while it is accessed.
    static func present(packageAt url: URL, scoped: Bool, from presenter: UIViewController,
                        onApplied: @escaping (String) -> Void) {
        let accessing = scoped && url.startAccessingSecurityScopedResource()
        let reading = UIAlertController(title: "Reading the package…", message: url.lastPathComponent, preferredStyle: .alert)
        presenter.present(reading, animated: true)
        Task { [weak presenter] in
            defer { if accessing { url.stopAccessingSecurityScopedResource() } }
            do {
                let package = try await AppCore.shared.prepareImport(path: url.path)
                reading.dismiss(animated: true) {
                    let nav = UINavigationController(rootViewController: ImportPreviewViewController(package: package, onApplied: onApplied))
                    nav.modalPresentationStyle = .formSheet
                    presenter?.present(nav, animated: true)
                }
            } catch {
                reading.dismiss(animated: true) { presenter?.showError(error, title: "Could not import the package") }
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
                let preview = try await AppCore.shared.previewImport(package, choices: choices)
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
        addSection("Changes", summary)

        let conflicted = p.conflictNotes
        if !conflicted.isEmpty {
            let count = conflicted.reduce(0) { $0 + $1.conflicts.count }
            let all = segmented(["All mine", "All package"], selected: nil) { [weak self] i in
                self?.choices.conflicts = [:]
                self?.choices.allConflicts = i == 0 ? "learner" : "package"
            }
            var rows = [settingRow("\(count) conflict\(count == 1 ? "" : "s")", hint: "Your edit is kept unless you choose the package.", control: all)]
            for note in conflicted {
                for conflict in note.conflicts { rows.append(conflictRow(note, conflict)) }
            }
            addSection("Conflicts · your edit and the package changed the same field", rows)
        }

        if !p.missing.isEmpty {
            var rows: [UIView] = []
            if p.missing.filter({ !$0.remembered }).count > 1 {
                rows.append(settingRow("\(p.missing.count) notes", control: segmented(["Keep all", "Remove all"], selected: nil) { [weak self] i in
                    self?.choices.missing = [:]
                    self?.choices.allMissing = i == 0 ? "keep" : "remove"
                }))
            }
            for note in p.missing {
                rows.append(settingRow(note.noteId, hint: note.remembered ? "Kept in an earlier import" : nil,
                                       control: segmented(["Keep", "Remove"], selected: note.choice == "remove" ? 1 : 0) { [weak self] i in
                    self?.choices.missing[note.noteId] = i == 0 ? "keep" : "remove"
                }))
            }
            addSection("Missing from the package · removed notes go to the archive", rows)
        }

        if !p.deleted.isEmpty {
            let rows = p.deleted.map { id in
                settingRow(id, control: segmented(["Skip", "Restore"], selected: choices.restoreDeleted.contains(id) ? 1 : 0) { [weak self] i in
                    if i == 1 { self?.choices.restoreDeleted.insert(id) } else { self?.choices.restoreDeleted.remove(id) }
                })
            }
            addSection("Notes you deleted · not added back unless you restore them", rows)
        }

        if !p.renames.isEmpty {
            let rows = p.renames.map { r in
                settingRow("\(r.oldNote) → \(r.newNote)", control: segmented(["Move history", "Keep separate"], selected: r.accepted ? 0 : 1) { [weak self] i in
                    if i == 1 { self?.choices.rejectedRenames.insert(r.newNote) } else { self?.choices.rejectedRenames.remove(r.newNote) }
                })
            }
            addSection("Possible renames · same content, new ID", rows)
        }

        if !updated.isEmpty {
            var rows = updated.prefix(50).map { u in settingRow(u.noteId, hint: Self.summary(of: u)) }
            if updated.count > 50 { rows.append(settingRow("… and \((updated.count - 50).formatted()) more")) }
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
        if u.restored { parts.append("restored from the archive") }
        return parts.joined(separator: " · ")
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

    /// One conflicting field: your version and the package version, side
    /// by side on a wide screen. Tap one to keep it.
    private func conflictRow(_ note: ImportPreview.NoteUpdate, _ conflict: ImportPreview.FieldConflict) -> UIView {
        let pick = { [weak self] (choice: String) in
            self?.choices.conflicts[note.noteId, default: [:]][conflict.field] = choice
            self?.refresh()
        }
        let sides = UIStackView(arrangedSubviews: [
            VersionButton(title: "Your version", value: conflict.learner, selected: conflict.chosen == "learner") { _ in pick("learner") },
            VersionButton(title: "Package version", value: conflict.package, selected: conflict.chosen == "package") { _ in pick("package") },
        ])
        let wide = traitCollection.horizontalSizeClass == .regular
        sides.axis = wide ? .horizontal : .vertical
        sides.distribution = wide ? .fillEqually : .fill
        sides.spacing = 8
        let field = conflict.field == "*" ? "whole note" : conflict.field
        let head = UIStackView(arrangedSubviews: [label(note.noteId, .legendInk, lines: 1), Badge(field), UIView()])
        head.spacing = 8
        head.alignment = .center
        var views: [UIView] = [head, sides]
        if note.mergeInvalid {
            views.append(label("The merged note broke a format rule, so your version is kept.", .small))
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
                let deckId = try await AppCore.shared.applyImport(package, choices: choices)
                AppCore.localChange()
                dismiss(animated: true) { self.onApplied(deckId) }
            } catch {
                applyButton.isEnabled = true
                showError(error, title: "Could not import the deck")
            }
        }
    }
}
