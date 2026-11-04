// Edit a note: each content field as safe HTML (DECK §6) with Make cloze
// and Color, the typed answer, the tags, a switch per card, and archive
// or delete. An archived note is read-only until it is restored. The note
// stays JSON, so media, labels and fields this screen does not show go
// back to the core unchanged. The core validates the edit and answers
// with the same problems and fixes as the deck validator.

import InzaCardView
import UIKit

final class NoteEditorViewController: ScrollingFormViewController, UIAdaptivePresentationControllerDelegate {
    private let key: String
    private var note: JSONValue = .null
    private var noteType = ""
    private var status = "live"
    /// The note as loaded, normalized like `editedNote()`: unsaved edits
    /// differ from it.
    private var baseline: JSONValue = .null
    /// One text view per (field, part index).
    private var editors: [(field: String, part: Int, view: FieldTextView)] = []
    private let typedField = TextField(text: nil, placeholder: "The expected typed answer", bordered: false)
    private let tagsField = TextField(text: nil, placeholder: "jlpt/n5 verbs", bordered: false)
    private let message = StatusLabel()
    private let saveItem = UIBarButtonItem(title: "Save", style: .done, target: nil, action: nil)
    var onSaved: (() -> Void)?

    struct Field: Sendable {
        var field: String
        var label: String
        var hint: String?
        var required = false
    }

    private nonisolated static let personal = Field(field: "personal", label: "Personal notes", hint: "Your own notes, shown last on the back")
    private nonisolated static let extra = Field(field: "extra", label: "Extra", hint: "Shown on the back")

    /// The content fields of each note type in DECK §8 order, with the
    /// labels and hints of the web editor.
    nonisolated static let fields: [String: [Field]] = [
        "prompt_response": [
            Field(field: "prompt", label: "Prompt", required: true),
            Field(field: "answer", label: "Answer", required: true),
            Field(field: "hint", label: "Hint", hint: "Shown before the answer when you ask for it"),
            Field(field: "reverse", label: "Reverse card", hint: "Adds a card that asks the other way: this text on its front"),
            personal,
        ],
        "cloze": [
            Field(field: "text", label: "Text", hint: "Select words and choose Make cloze to hide them", required: true),
            extra, personal,
        ],
        "occlusion": [Field(field: "prompt", label: "Prompt"), extra, personal],
    ]

    private static let typeNames = ["prompt_response": "Prompt and answer", "cloze": "Cloze", "occlusion": "Image occlusion"]

    /// The colors a deck may use (DECK §6 Color).
    private static let colors = ["red", "orange", "yellow", "green", "blue", "purple", "gray"]

    init(key: String) {
        self.key = key
        super.init(nibName: nil, bundle: nil)
        title = "Edit note"
        maxWidth = 680
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Opens the editor for a note as a form sheet over `presenter`.
    static func present(key: String, from presenter: UIViewController, onSaved: (() -> Void)? = nil) {
        let editor = NoteEditorViewController(key: key)
        editor.onSaved = onSaved
        let nav = UINavigationController(rootViewController: editor)
        nav.modalPresentationStyle = .formSheet
        nav.presentationController?.delegate = editor
        presenter.present(nav, animated: true)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.leftBarButtonItem = UIBarButtonItem(systemItem: .cancel, primaryAction: UIAction { [weak self] _ in
            self?.leave()
        })
        saveItem.primaryAction = UIAction(title: "Save") { [weak self] _ in self?.save() }
        saveItem.isEnabled = false
        navigationItem.rightBarButtonItem = saveItem
        load()
    }

    private func load() {
        Task {
            do {
                let view = try await AppCore.shared.note(key: key)
                note = view["note"] ?? .null
                noteType = note["type"]?.string ?? ""
                status = view["status"]?.string ?? "live"
                let cards = status == "live" ? try await AppCore.shared.noteCards(key: key) : []
                render(deck: view["deck_id"]?.string ?? "", id: view["note_id"]?.string ?? "", cards: cards)
            } catch {
                showError(error, title: "Could not open the note")
            }
        }
    }

    // MARK: Render

    private func render(deck: String, id: String, cards: [NoteCard]) {
        clear()
        editors = []
        let archived = status == "archived"
        saveItem.isEnabled = status == "live"
        navigationItem.rightBarButtonItem = status == "live" ? saveItem : nil

        let type = Badge(Self.typeNames[noteType] ?? noteType)
        let place = label("\(deck) · \(id)", .meta, lines: 2)
        let head = UIStackView(arrangedSubviews: [type, place])
        head.spacing = 8
        head.alignment = .center
        column.addArrangedSubview(head)
        column.addArrangedSubview(message)

        if status == "deleted" {
            column.addArrangedSubview(label("This note does not exist any more. A later import of its deck does not add it back without asking.", .body))
            return
        }
        if archived {
            let restore = InzaButton("Restore note", size: .sm) { [weak self] in self?.setStatus("restore_note") }
            let text = label("This note is in the archive. Its cards keep their history and are not studied. Restore it to study and edit it again.", .small)
            text.textColor = Palette.ink
            let row = UIStackView(arrangedSubviews: [Badge("archived", tone: .suspended), text, restore])
            row.spacing = 12
            row.alignment = .center
            addSection(nil, [padded(row)])
        }

        for spec in Self.fields[noteType] ?? [] {
            var parts = note[spec.field]?.array ?? []
            if parts.isEmpty { parts = [.object([:])] }
            // An archived note is read-only: an empty optional field shows nothing.
            if archived, !spec.required, !parts.contains(where: { !($0["html"]?.string ?? "").isEmpty || $0["media"]?.array?.isEmpty == false }) {
                continue
            }
            for (i, part) in parts.enumerated() {
                var title = spec.label
                if parts.count > 1 { title += " · \(part["label"]?.string ?? "part \(i + 1)")" } else if let l = part["label"]?.string { title += " · \(l)" }
                let editor = FieldTextView()
                editor.text = part["html"]?.string ?? ""
                editor.isEditable = !archived
                editor.accessibilityLabel = title
                if part["media"]?.array?.isEmpty == false {
                    editor.accessibilityHint = "This part also has media, which stays as it is."
                }
                editors.append((spec.field, i, editor))
                addField(title, optional: !spec.required && !archived, hint: i == 0 ? spec.hint : nil,
                         tools: archived ? [] : tools(spec.field, editor), editor)
            }
        }
        if noteType == "prompt_response", !archived || !(note["typed"]?.string ?? "").isEmpty {
            typedField.text = note["typed"]?.string
            typedField.isEnabled = !archived
            typedField.accessibilityLabel = "Typed answer"
            addField("Typed answer", optional: !archived, hint: "You type this before the reveal on the forward card", typedField)
        }
        let tags = (note["tags"]?.array ?? []).compactMap(\.string).joined(separator: " ")
        if !archived || !tags.isEmpty {
            tagsField.text = tags
            tagsField.isEnabled = !archived
            tagsField.accessibilityLabel = "Tags"
            addField("Tags", optional: !archived, hint: "Separated by spaces. Use / for levels, such as jlpt/n5", tagsField)
        }
        baseline = editedNote()
        guard !archived else { return }

        column.setCustomSpacing(16, after: column.arrangedSubviews.last!)
        column.addArrangedSubview(label("Fields take plain text or simple HTML: <b>, <mark>, <ruby>, lists, tables and MathML. Inza rejects anything else and says how to fix it.", .small))

        let live = cards.filter { $0.status == "live" }
        if !live.isEmpty {
            addSection("Cards · suspended cards are not studied", live.map { card in
                settingRow(variantName(type: noteType, variant: card.variant), hint: card.suspended ? "Suspended" : "Active",
                           control: inzaSwitch(!card.suspended, label: variantName(type: noteType, variant: card.variant)) { [weak self] on in
                               self?.suspend(card, !on)
                           })
            })
        }

        let explain = label("Archive keeps the note and the history of its cards, out of study, until you restore it. Delete keeps only the history of the cards you answered. A later import of the deck does not add a deleted note back without asking.", .small)
        let archive = InzaButton("Archive note") { [weak self] in self?.setStatus("archive_note") }
        let delete = InzaButton("Delete note", kind: .danger) { [weak self] in self?.confirmDelete() }
        let buttons = UIStackView(arrangedSubviews: [archive, delete, UIView()])
        buttons.spacing = 8
        column.setCustomSpacing(24, after: column.arrangedSubviews.last!)
        column.addArrangedSubview(label("Archive or delete", .legendInk))
        column.addArrangedSubview(explain)
        column.addArrangedSubview(buttons)
    }

    /// A field: its name (with Optional), its hint, tools beside the name,
    /// and the input in a panel.
    private func addField(_ name: String, optional: Bool, hint: String?, tools: [UIView] = [], _ input: UIView) {
        if let last = column.arrangedSubviews.last { column.setCustomSpacing(20, after: last) }
        let title = label(name, .heading)
        title.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16, weight: 500))
        var head: [UIView] = [title]
        if optional { head.append(label("Optional", .meta)) }
        let row = UIStackView(arrangedSubviews: head + [UIView()] + tools)
        row.spacing = 8
        row.alignment = .center
        column.addArrangedSubview(row)
        if let hint { column.addArrangedSubview(label(hint, .small)) }
        column.addArrangedSubview(Panel(rows: [input]))
    }

    private func padded(_ view: UIView) -> UIView {
        let box = UIStackView(arrangedSubviews: [view])
        box.isLayoutMarginsRelativeArrangement = true
        box.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0)
        return box
    }

    /// Make cloze (the text of a cloze note) and Color: they wrap the
    /// selected words, so the learner writes no markup (DECK §11
    /// Authoring help).
    private func tools(_ field: String, _ editor: FieldTextView) -> [UIView] {
        var tools: [UIView] = []
        if noteType == "cloze", field == "text" {
            let cloze = InzaButton("Make cloze", size: .sm) { [weak self, weak editor] in
                guard let self, let editor else { return }
                let id = Self.nextClozeId(self.editors.filter { $0.field == "text" }.map(\.view.text))
                self.wrap(editor, "<span data-cloze=\"\(id)\">", empty: "Select the words to hide first.")
            }
            cloze.accessibilityLabel = "Make cloze"
            tools.append(cloze)
        }
        let color = InzaButton("Color", size: .sm)
        color.accessibilityLabel = "Color for \(editor.accessibilityLabel ?? field)"
        color.menu = UIMenu(children: Self.colors.map { name in
            UIAction(title: name) { [weak self, weak editor] _ in
                guard let editor else { return }
                self?.wrap(editor, "<span style=\"color: \(name)\">", empty: "Select the words to color first.")
            }
        })
        color.showsMenuAsPrimaryAction = true
        tools.append(color)
        return tools
    }

    /// Wraps the selection of `editor` in `open`…`</span>`; with nothing
    /// selected, says `empty`.
    private func wrap(_ editor: FieldTextView, _ open: String, empty: String) {
        let range = editor.selectedRange
        guard range.length > 0, let text = editor.text as NSString? else { return message.show(empty, .failure) }
        message.show(nil)
        let selected = text.substring(with: range)
        editor.text = text.replacingCharacters(in: range, with: open + selected + "</span>")
        editor.selectedRange = NSRange(location: range.location + (open as NSString).length, length: range.length)
        editor.becomeFirstResponder()
    }

    /// The next unused cloze ID (`c3` after `c1` and `c2`). IDs are never
    /// renumbered (DECK §10), so a new cloze never takes the history of
    /// another one.
    static func nextClozeId(_ html: [String]) -> String {
        let pattern = /data-cloze\s*=\s*["']c(\d+)["']/
        let used = html.flatMap { $0.matches(of: pattern).compactMap { Int($0.1) } }
        return "c\((used.max() ?? 0) + 1)"
    }

    // MARK: Actions

    /// The note as edited on screen.
    func editedNote() -> JSONValue {
        var draft = NoteDraft(note: note)
        for e in editors { draft.html[NoteDraft.Slot(field: e.field, part: e.part)] = e.view.text }
        if noteType == "prompt_response" { draft.typed = typedField.text ?? "" }
        draft.tags = tagsField.text ?? ""
        return draft.result()
    }

    private var hasEdits: Bool { status == "live" && editedNote() != baseline }

    /// Cancel or a swipe down: asks first when there are unsaved edits.
    private func leave() {
        guard hasEdits else { return dismiss(animated: true) }
        let alert = UIAlertController(title: "Leave without saving your changes?", message: nil, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Keep editing", style: .cancel))
        alert.addAction(UIAlertAction(title: "Leave", style: .destructive) { [weak self] _ in self?.dismiss(animated: true) })
        present(alert, animated: true)
    }

    func presentationControllerShouldDismiss(_ presentationController: UIPresentationController) -> Bool { !hasEdits }

    func presentationControllerDidAttemptToDismiss(_ presentationController: UIPresentationController) { leave() }

    private func save() {
        view.endEditing(true)
        saveItem.isEnabled = false
        message.show(nil)
        let edited = editedNote()
        Task {
            defer { saveItem.isEnabled = true }
            do {
                try await AppCore.shared.editNote(key: key, note: edited)
                AppCore.localChange()
                onSaved?()
                dismiss(animated: true)
            } catch {
                message.show(error)
                scroll.setContentOffset(.zero, animated: true)
            }
        }
    }

    private func suspend(_ card: NoteCard, _ suspended: Bool) {
        Task {
            do {
                try await AppCore.shared.suspend(cards: [card.id], suspended)
                AppCore.localChange()
                onSaved?()
                load()
            } catch {
                showError(error, title: "Could not change the card")
                load()
            }
        }
    }

    /// Archives or restores the note (DECK §11 Cards: archived cards keep
    /// their identity, schedule and history).
    private func setStatus(_ op: String) {
        Task {
            do {
                try await AppCore.shared.perform(op, ["key": key])
                AppCore.localChange()
                onSaved?()
                load()
            } catch {
                showError(error, title: op == "archive_note" ? "Could not archive the note" : "Could not restore the note")
            }
        }
    }

    private func confirmDelete() {
        let alert = UIAlertController(title: "Delete this note?",
                                      message: "Its reviewed cards are archived with their history. A later import does not add the note back without asking.",
                                      preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Delete", style: .destructive) { [weak self] _ in
            guard let self else { return }
            Task {
                do {
                    try await AppCore.shared.deleteNote(key: self.key)
                    AppCore.localChange()
                    self.onSaved?()
                    self.dismiss(animated: true)
                } catch {
                    self.showError(error, title: "Could not delete the note")
                }
            }
        })
        present(alert, animated: true)
    }
}

/// The edits to one note: HTML per content part, the typed answer, and the
/// tags as text. `result()` is the note to send to `edit_note`.
struct NoteDraft {
    struct Slot: Hashable { var field: String; var part: Int }

    let note: JSONValue
    var html: [Slot: String] = [:]
    /// nil: unchanged.
    var typed: String?
    var tags: String?

    var type: String { note["type"]?.string ?? "" }

    /// Changed HTML in place, so labels, languages and media of each part
    /// stay. Empty parts (no HTML, no media) go; an optional field with no
    /// parts left is left out.
    func result() -> JSONValue {
        var out = note
        for field in (NoteEditorViewController.fields[type] ?? []).map(\.field) {
            var parts = note[field]?.array ?? [.object([:])]
            for (slot, text) in html where slot.field == field && slot.part < parts.count {
                let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
                parts[slot.part]["html"] = trimmed.isEmpty ? nil : .string(trimmed)
            }
            parts = parts.filter { $0["html"]?.string != nil || $0["media"]?.array?.isEmpty == false }
            out[field] = parts.isEmpty ? nil : .array(parts)
        }
        if let typed {
            let t = typed.trimmingCharacters(in: .whitespaces)
            out["typed"] = t.isEmpty ? nil : .string(t)
        }
        if let tags {
            let list = tags.split(whereSeparator: { $0 == " " || $0 == "," }).map(String.init)
            out["tags"] = list.isEmpty ? JSONValue?.none : JSONValue(list)
        }
        return out.removingNulls()
    }
}

extension JSONValue {
    /// The value without object members that are null (an optional field
    /// is left out, never written as null: DECK §1).
    func removingNulls() -> JSONValue {
        switch self {
        case let .object(o): .object(o.compactMapValues { $0.isNull ? JSONValue?.none : $0.removingNulls() })
        case let .array(a): .array(a.map { $0.removingNulls() })
        default: self
        }
    }
}

/// A multi-line field for HTML: card font, grows with its text.
final class FieldTextView: UITextView {
    init() {
        super.init(frame: .zero, textContainer: nil)
        font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.card(17))
        adjustsFontForContentSizeCategory = true
        textColor = Palette.ink
        tintColor = Palette.focus
        backgroundColor = .clear
        isScrollEnabled = false
        autocapitalizationType = .none
        autocorrectionType = .no
        smartQuotesType = .no
        smartDashesType = .no
        textContainerInset = UIEdgeInsets(top: 12, left: 0, bottom: 12, right: 0)
        textContainer.lineFragmentPadding = 0
        heightAnchor.constraint(greaterThanOrEqualToConstant: 48).isActive = true
    }

    required init?(coder: NSCoder) { fatalError() }
}
