// The import preview (DECK_DESIGN §11 Import and update): the target deck,
// what changes, conflicts side by side (learner version by default), and
// notes missing from the package with Keep or Remove. Apply writes all of
// it in one transaction.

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
        let json = choices.json
        let package = package
        Task {
            do {
                let out = try await AppCore.shared.run { try $0.previewImport(package: package, choicesJson: json) }
                guard mine == generation else { return }
                preview = try AppCore.decode(ImportPreview.self, out)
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

        // Heading.
        let heading = label(p.title, .title)
        column.addArrangedSubview(heading)
        let sub = label("\(p.packageId) · \(package.noteCount()) notes", .meta)
        column.addArrangedSubview(sub)

        // Target deck.
        var targetRows: [UIView] = []
        if p.target.candidates.isEmpty {
            targetRows.append(settingRow("New deck", hint: p.target.deckId))
        } else {
            let control = UISegmentedControl(items: ["Update this deck", "Import as a separate deck"])
            control.selectedSegmentIndex = p.target.mode == "update" ? 0 : 1
            control.addAction(UIAction { [weak self, weak control] _ in
                guard let self, let control else { return }
                let candidate = p.target.candidates.first?.id ?? p.target.deckId
                self.choices.target = control.selectedSegmentIndex == 0 ? .update(candidate) : .separate
                self.refresh()
            }, for: .valueChanged)
            let stack = UIStackView(arrangedSubviews: [
                label(p.target.candidates.map(\.title).joined(separator: ", "), .body),
                control,
            ])
            stack.axis = .vertical
            stack.spacing = 10
            stack.isLayoutMarginsRelativeArrangement = true
            stack.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0)
            targetRows.append(stack)
            if p.target.titleDiffers {
                let warn = Badge("The titles differ: the decks may be unrelated", tone: .warn)
                let wrap = UIStackView(arrangedSubviews: [warn])
                wrap.alignment = .leading
                wrap.axis = .vertical
                wrap.isLayoutMarginsRelativeArrangement = true
                wrap.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: 0, bottom: 12, trailing: 0)
                targetRows.append(wrap)
            }
        }
        addSection("Deck", targetRows)

        // Summary.
        var summary: [UIView] = [
            countRow("Notes added", p.added.count),
            countRow("Notes updated", p.updated.filter { !$0.packageFields.isEmpty || !$0.tagsAdded.isEmpty || !$0.tagsRemoved.isEmpty }.count),
            countRow("Notes unchanged", p.unchanged.count),
        ]
        if !p.renames.isEmpty { summary.append(countRow("Possible renames", p.renames.count)) }
        summary.append(countRow("Cards new", p.cards.new.count))
        if !p.cards.kept.isEmpty { summary.append(countRow("Cards kept", p.cards.kept.count)) }
        if !p.cards.restored.isEmpty { summary.append(countRow("Cards restored", p.cards.restored.count)) }
        if !p.cards.archived.isEmpty { summary.append(countRow("Cards archived", p.cards.archived.count)) }
        if !p.cards.deleted.isEmpty { summary.append(countRow("Cards deleted", p.cards.deleted.count)) }
        let assetBytes = (p.assets.added + p.assets.replaced).reduce(0) { $0 + $1.size }
        let assetCount = p.assets.added.count + p.assets.replaced.count
        if assetCount > 0 || !p.assets.removed.isEmpty {
            var text = "\(p.assets.added.count) added"
            if !p.assets.replaced.isEmpty { text += ", \(p.assets.replaced.count) replaced" }
            if !p.assets.removed.isEmpty { text += ", \(p.assets.removed.count) removed" }
            summary.append(settingRow("Media", hint: text, control: label(ByteCountFormatter.string(fromByteCount: Int64(assetBytes), countStyle: .file), .body)))
        }
        addSection("Changes", summary)

        // Conflicts.
        let conflicted = p.conflictNotes
        if !conflicted.isEmpty {
            var rows: [UIView] = [allRow(
                "\(conflicted.reduce(0) { $0 + $1.conflicts.count }) conflicts", options: ["Keep mine", "Use package"],
                selected: choices.allConflicts == "package" ? 1 : (choices.allConflicts == "learner" ? 0 : nil)) { [weak self] i in
                    self?.choices.conflicts = [:]
                    self?.choices.allConflicts = i == 0 ? "learner" : "package"
                    self?.refresh()
                }]
            for note in conflicted {
                for conflict in note.conflicts {
                    rows.append(conflictRow(note: note.noteId, conflict: conflict))
                }
            }
            addSection("Conflicts · your version is kept unless you choose the package", rows)
        }

        // Missing notes.
        if !p.missing.isEmpty {
            var rows: [UIView] = [allRow("\(p.missing.count) notes are not in the package", options: ["Keep all", "Remove all"],
                                         selected: choices.allMissing == "remove" ? 1 : (choices.allMissing == "keep" ? 0 : nil)) { [weak self] i in
                self?.choices.missing = [:]
                self?.choices.allMissing = i == 0 ? "keep" : "remove"
                self?.refresh()
            }]
            for note in p.missing {
                let control = UISegmentedControl(items: ["Keep", "Remove"])
                control.selectedSegmentIndex = note.choice == "remove" ? 1 : 0
                control.addAction(UIAction { [weak self, weak control] _ in
                    guard let self, let control else { return }
                    self.choices.missing[note.noteId] = control.selectedSegmentIndex == 0 ? "keep" : "remove"
                    self.refresh()
                }, for: .valueChanged)
                rows.append(settingRow(note.noteId, hint: note.remembered ? "Your earlier choice" : nil, control: control))
            }
            addSection("Missing from the package · removed notes go to the archive", rows)
        }

        // Notes the learner deleted.
        if !p.deleted.isEmpty {
            var rows: [UIView] = []
            for id in p.deleted {
                let toggle = UISwitch()
                toggle.onTintColor = Palette.ink
                toggle.isOn = choices.restoreDeleted.contains(id)
                toggle.addAction(UIAction { [weak self, weak toggle] _ in
                    guard let self, let toggle else { return }
                    if toggle.isOn { self.choices.restoreDeleted.insert(id) } else { self.choices.restoreDeleted.remove(id) }
                    self.refresh()
                }, for: .valueChanged)
                rows.append(settingRow(id, hint: "You deleted this note. Restore it?", control: toggle))
            }
            addSection("Deleted notes", rows)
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

    private func countRow(_ name: String, _ count: Int) -> UIView {
        let value = label(count.formatted(), .num)
        value.textColor = count == 0 ? Palette.ink3 : Palette.ink
        return settingRow(name, control: value)
    }

    private func allRow(_ title: String, options: [String], selected: Int?, onChange: @escaping (Int) -> Void) -> UIView {
        let control = UISegmentedControl(items: options)
        control.selectedSegmentIndex = selected ?? UISegmentedControl.noSegment
        control.addAction(UIAction { [weak control] _ in
            guard let control else { return }
            onChange(control.selectedSegmentIndex)
        }, for: .valueChanged)
        return settingRow(title, control: control)
    }

    /// One field side by side: your version and the package version.
    private func conflictRow(note: String, conflict: ImportPreview.FieldConflict) -> UIView {
        let stack = UIStackView()
        stack.axis = .vertical
        stack.spacing = 8
        stack.isLayoutMarginsRelativeArrangement = true
        stack.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0)
        let name = label("\(note) · \(conflict.field)", .legendInk)
        stack.addArrangedSubview(name)
        let pick = conflict.chosen
        func side(_ title: String, _ value: JSONValue, chosen: Bool) -> UIView {
            let box = UIStackView(arrangedSubviews: [label(title, .legend), label(value.display, .body)])
            box.axis = .vertical
            box.spacing = 4
            box.isLayoutMarginsRelativeArrangement = true
            box.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 10, leading: 12, bottom: 10, trailing: 12)
            box.backgroundColor = chosen ? Palette.hover : Palette.sunk
            box.layer.cornerRadius = 8
            box.layer.borderWidth = chosen ? 2 : 0
            box.layer.borderColor = Palette.ink.resolvedColor(with: traitCollection).cgColor
            return box
        }
        let sides = UIStackView(arrangedSubviews: [
            side("Yours", conflict.learner, chosen: pick == "learner"),
            side("Package", conflict.package, chosen: pick == "package"),
        ])
        sides.axis = traitCollection.horizontalSizeClass == .regular ? .horizontal : .vertical
        sides.distribution = .fillEqually
        sides.spacing = 8
        stack.addArrangedSubview(sides)
        let control = UISegmentedControl(items: ["Keep yours", "Use package"])
        control.selectedSegmentIndex = pick == "package" ? 1 : 0
        control.addAction(UIAction { [weak self, weak control] _ in
            guard let self, let control else { return }
            self.choices.conflicts[note, default: [:]][conflict.field] = control.selectedSegmentIndex == 0 ? "learner" : "package"
            self.refresh()
        }, for: .valueChanged)
        stack.addArrangedSubview(control)
        return stack
    }

    private func apply() {
        applyButton.isEnabled = false
        let json = choices.json
        let package = package
        Task {
            do {
                let out = try await AppCore.shared.run { try $0.applyImport(package: package, choicesJson: json) }
                let report = try AppCore.decode(ImportReport.self, out)
                NotificationCenter.default.post(name: AppCore.didChange, object: nil)
                if SyncSettings.isSignedIn { Task { _ = try? await SyncController.shared.sync() } }
                dismiss(animated: true) { self.onApplied(report.deckId) }
            } catch {
                applyButton.isEnabled = true
                showError(error, title: "Could not import")
            }
        }
    }
}
