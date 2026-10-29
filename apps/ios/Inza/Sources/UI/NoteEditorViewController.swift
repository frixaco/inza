// Edit a note: each content field as safe HTML (DECK §6), the typed answer,
// and the tags. The note stays JSON, so media, labels and fields this screen
// does not show go back to the core unchanged. The core validates the edit
// and answers with the same problems and fixes as the deck validator.

import InzaCardView
import UIKit

final class NoteEditorViewController: ScrollingFormViewController {
    private let key: String
    private var note: JSONValue = .null
    private var noteType = ""
    /// One text view per (field, part index).
    private var editors: [(field: String, part: Int, view: FieldTextView)] = []
    private let typedField = UITextField()
    private let tagsField = UITextField()
    private let errorLabel = label(nil, .small)
    private let saveItem = UIBarButtonItem(title: "Save", style: .done, target: nil, action: nil)
    var onSaved: (() -> Void)?

    /// Content fields per note type in DECK §8 order; true: required.
    nonisolated static let fields: [String: [(String, Bool)]] = [
        "prompt_response": [("prompt", true), ("answer", true), ("hint", false), ("reverse", false), ("personal", false)],
        "cloze": [("text", true), ("extra", false), ("personal", false)],
        "occlusion": [("prompt", false), ("extra", false), ("personal", false)],
    ]

    static let fieldNames = [
        "prompt": "Prompt", "answer": "Answer", "hint": "Hint", "reverse": "Reverse",
        "text": "Text", "extra": "Extra", "personal": "Personal notes",
    ]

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
        presenter.present(nav, animated: true)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.leftBarButtonItem = UIBarButtonItem(systemItem: .cancel, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        saveItem.primaryAction = UIAction(title: "Save") { [weak self] _ in self?.save() }
        saveItem.isEnabled = false
        navigationItem.rightBarButtonItem = saveItem
        errorLabel.textColor = Palette.againInk
        Task {
            do {
                let view = try await AppCore.shared.call("note", ["key": key], as: JSONValue.self)
                note = view["note"] ?? .null
                noteType = note["type"]?.string ?? ""
                render(deck: view["deck_id"]?.string ?? "", id: view["note_id"]?.string ?? "")
                saveItem.isEnabled = true
            } catch {
                showError(error, title: "Could not open the note")
            }
        }
    }

    private func render(deck: String, id: String) {
        clear()
        let head = label("\(noteType.replacingOccurrences(of: "_", with: " ")) · \(deck) · \(id)", .meta)
        head.numberOfLines = 2
        column.addArrangedSubview(head)
        column.addArrangedSubview(errorLabel)

        for (field, required) in Self.fields[noteType] ?? [] {
            var parts = note[field]?.array ?? []
            if parts.isEmpty { parts = [.object([:])] }
            for (i, part) in parts.enumerated() {
                var title = Self.fieldNames[field] ?? field
                if parts.count > 1 { title += " \(i + 1)" }
                if let l = part["label"]?.string { title += " · \(l)" }
                if !required { title += " (optional)" }
                let editor = FieldTextView()
                editor.text = part["html"]?.string ?? ""
                editor.accessibilityLabel = title
                if part["media"]?.array?.isEmpty == false {
                    editor.accessibilityHint = "This part also has media, which stays as it is."
                }
                editors.append((field, i, editor))
                addSection(title, [editor])
            }
        }
        if noteType == "prompt_response" {
            styleField(typedField, text: note["typed"]?.string, placeholder: "The expected typed answer")
            addSection("Typed answer (optional)", [typedField])
        }
        styleField(tagsField, text: (note["tags"]?.array ?? []).compactMap(\.string).joined(separator: " "),
                   placeholder: "jlpt/n5 verbs")
        addSection("Tags · separated by spaces, levels with /", [tagsField])

        let hint = label("Fields are safe HTML, such as <b>, <ruby> and <span data-cloze=\"c1\">. Media stays as it is.", .small)
        column.setCustomSpacing(16, after: column.arrangedSubviews.last!)
        column.addArrangedSubview(hint)
        let delete = InzaButton("Delete note", kind: .danger) { [weak self] in self?.confirmDelete() }
        column.setCustomSpacing(32, after: hint)
        let row = UIStackView(arrangedSubviews: [delete, UIView()])
        column.addArrangedSubview(row)
    }

    private func styleField(_ field: UITextField, text: String?, placeholder: String) {
        field.text = text
        field.placeholder = placeholder
        field.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16))
        field.adjustsFontForContentSizeCategory = true
        field.textColor = Palette.ink
        field.tintColor = Palette.focus
        field.autocapitalizationType = .none
        field.autocorrectionType = .no
        field.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
    }

    /// The note as edited on screen.
    func editedNote() -> JSONValue {
        var draft = NoteDraft(note: note)
        for e in editors { draft.html[NoteDraft.Slot(field: e.field, part: e.part)] = e.view.text }
        if noteType == "prompt_response" { draft.typed = typedField.text ?? "" }
        draft.tags = tagsField.text ?? ""
        return draft.result()
    }

    private func save() {
        view.endEditing(true)
        saveItem.isEnabled = false
        errorLabel.text = nil
        let edited = editedNote()
        Task {
            defer { saveItem.isEnabled = true }
            do {
                try await AppCore.shared.perform("edit_note", ["key": key, "note": edited])
                AppCore.localChange()
                onSaved?()
                dismiss(animated: true)
            } catch {
                errorLabel.text = describe(error)
                scroll.setContentOffset(.zero, animated: true)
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
                    try await AppCore.shared.perform("delete_note", ["key": self.key])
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
        for (field, _) in NoteEditorViewController.fields[type] ?? [] {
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
