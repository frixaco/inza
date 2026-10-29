// Sync conflicts (SYNC §6.2, §6.3). Each open conflict shows both versions
// of each field side by side: the value the server kept and the value that
// came second. The learner picks one per field or writes a new value. A
// conflict on a deleted record can keep the delete or restore the record
// with the edit. Events the server rejected (§9.5) are listed below.

import InzaCardView
import UIKit

final class ConflictsViewController: ScrollingFormViewController {
    override init(nibName: String? = nil, bundle: Bundle? = nil) {
        super.init(nibName: nil, bundle: nil)
        title = "Conflicts"
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        NotificationCenter.default.addObserver(self, selector: #selector(reload), name: AppCore.didChange, object: nil)
        reload()
    }

    private struct Issues: Decodable {
        struct Rejected: Decodable { var reason: String; var seq: Int64? }
        var rejected: [Rejected]
        var conflicts: [ConflictEntry]
    }

    @objc private func reload() {
        Task {
            do {
                render(try await AppCore.shared.call("issues", as: Issues.self))
            } catch {
                showError(error, title: "Could not load conflicts")
            }
        }
    }

    private func render(_ issues: Issues) {
        clear()
        if issues.conflicts.isEmpty && issues.rejected.isEmpty {
            column.addArrangedSubview(label("No conflicts", .heading))
            column.addArrangedSubview(label("When two devices change the same field differently, the server keeps the first change and both versions appear here. Nothing is overwritten until you choose.", .body))
            return
        }
        if !issues.conflicts.isEmpty {
            column.addArrangedSubview(label("The server kept the first change. Choose a version for each field. Open conflicts do not stop study or sync.", .small))
        }
        for conflict in issues.conflicts {
            let card = ConflictCard(conflict, wide: traitCollection.horizontalSizeClass == .regular)
            card.onResolve = { [weak self, weak card] resolution in
                card?.setBusy(true)
                self?.resolve(conflict, resolution) { card?.setBusy(false) }
            }
            column.setCustomSpacing(24, after: column.arrangedSubviews.last ?? column)
            column.addArrangedSubview(sectionHeader(ConflictCard.title(conflict.kind)))
            column.addArrangedSubview(card)
        }
        if !issues.rejected.isEmpty {
            addSection("Changes the server rejected", issues.rejected.map { r in
                settingRow(r.reason, control: r.seq.map { label("#\($0)", .num) })
            })
        }
    }

    private func resolve(_ conflict: ConflictEntry, _ resolution: ConflictResolution, failed: @escaping () -> Void) {
        Task {
            do {
                try await AppCore.shared.perform("resolve_conflict", resolution.arguments(id: conflict.id))
                NotificationCenter.default.post(name: AppCore.didChange, object: nil)
                SyncController.shared.syncSoon()
            } catch {
                failed()
                showError(error, title: "Could not resolve the conflict")
            }
        }
    }
}

/// The learner's choice for one conflict: per field, the kept value, the
/// other value, or a new value (`FieldChoice` in the core), and for a
/// deleted record, whether to restore it.
struct ConflictResolution: Equatable {
    enum Pick: Equatable {
        case current, proposed
        case value(JSONValue)

        /// A new value for a text field, in the field's own shape: one
        /// part with only HTML. Empty text clears the field.
        static func html(_ text: String) -> Pick {
            let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
            return .value(t.isEmpty ? .null : [["html": .string(t)]])
        }
    }

    var picks: [UInt32: Pick] = [:]
    var restore = false

    /// True when every field has a pick. A field without a pick would keep
    /// the server value silently, so the app asks for each one.
    func isComplete(_ conflict: ConflictEntry) -> Bool {
        conflict.fields.allSatisfy { picks[$0.fieldId] != nil }
    }

    func arguments(id: String) -> [String: any Sendable] {
        var choices: [String: JSONValue] = [:]
        for (field, pick) in picks {
            choices[String(field)] = switch pick {
            case .current: ["choice": "current"]
            case .proposed: ["choice": "proposed"]
            case let .value(v): ["choice": "value", "value": v]
            }
        }
        return ["id": id, "choices": JSONValue.object(choices), "restore": restore]
    }
}

extension JSONValue {
    /// The HTML of a content field with at most one part that holds only
    /// HTML (DECK §1 short form), so it can be edited as text. nil when the
    /// value has media, labels or more parts.
    var editableHTML: String? {
        switch self {
        case .null: ""
        case let .string(s): s
        case let .array(parts) where parts.isEmpty: ""
        case let .array(parts) where parts.count == 1:
            if case let .object(o) = parts[0], o.count == 1 { o["html"]?.string } else { nil }
        default: nil
        }
    }
}

/// One open conflict: a version picker per field and the resolve buttons.
private final class ConflictCard: Panel {
    var onResolve: ((ConflictResolution) -> Void)?

    private let conflict: ConflictEntry
    private var resolution = ConflictResolution()
    private var versions: [UInt32: [VersionButton]] = [:]
    private var buttons: [InzaButton] = []
    private var deleted: Bool { conflict.kind == "edit_on_deleted" || conflict.kind == "stale_delete" }

    static func title(_ kind: String) -> String {
        switch kind {
        case "field": "Edited on two devices"
        case "whole_record": "The whole note changed on two devices"
        case "edit_on_deleted": "Deleted on one device, edited on another"
        case "stale_delete": "Deleted after an edit on another device"
        default: kind.replacingOccurrences(of: "_", with: " ")
        }
    }

    init(_ conflict: ConflictEntry, wide: Bool) {
        self.conflict = conflict
        super.init(rows: [])
        let head = UIStackView(arrangedSubviews: [Badge(conflict.recordType), label(conflict.recordId, .meta, lines: 1)])
        head.spacing = 8
        head.alignment = .center
        (head.arrangedSubviews[1] as! UILabel).lineBreakMode = .byTruncatingMiddle
        add(padded(head))
        for field in conflict.fields {
            add(fieldRow(field, wide: wide))
            // A restore brings the edit back, so the edit is the default.
            if deleted { pick(field.fieldId, .proposed) }
        }
        if deleted {
            buttons = [
                InzaButton("Keep deleted", size: .sm) { [weak self] in self?.submit(restore: false) },
                InzaButton("Restore with the edit", size: .sm) { [weak self] in self?.submit(restore: true) },
            ]
        } else {
            buttons = [InzaButton("Keep chosen versions", size: .sm) { [weak self] in self?.submit(restore: false) }]
        }
        let row = UIStackView(arrangedSubviews: buttons + [UIView()])
        row.spacing = 8
        add(padded(row))
        update()
    }

    required init?(coder: NSCoder) { fatalError() }

    func setBusy(_ busy: Bool) {
        buttons.forEach { $0.isEnabled = !busy }
        if !busy { update() }
    }

    private func padded(_ view: UIView) -> UIView {
        let box = UIStackView(arrangedSubviews: [view])
        box.isLayoutMarginsRelativeArrangement = true
        box.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0)
        return box
    }

    private func fieldRow(_ field: ConflictEntry.Field, wide: Bool) -> UIView {
        var options = [
            VersionButton(title: "Kept on the server", value: field.current) { [weak self] _ in self?.pick(field.fieldId, .current) },
            VersionButton(title: "Other device", value: field.proposed) { [weak self] _ in self?.pick(field.fieldId, .proposed) },
        ]
        // A new value only for plain text fields; media and multi-part
        // content are edited in the note editor after the conflict.
        if conflict.recordType == "note", let html = field.current.editableHTML, field.proposed.editableHTML != nil {
            options.append(VersionButton(title: "New value", editing: html) { [weak self] text in
                self?.pick(field.fieldId, .html(text))
            })
        }
        versions[field.fieldId] = options
        let sides = UIStackView(arrangedSubviews: options)
        sides.axis = wide ? .horizontal : .vertical
        sides.distribution = wide ? .fillEqually : .fill
        sides.spacing = 8
        let stack = UIStackView(arrangedSubviews: [label(field.name, .legendInk), sides])
        stack.axis = .vertical
        stack.spacing = 8
        return padded(stack)
    }

    private func pick(_ field: UInt32, _ pick: ConflictResolution.Pick) {
        resolution.picks[field] = pick
        let index = switch pick { case .current: 0; case .proposed: 1; case .value: 2 }
        for (i, button) in (versions[field] ?? []).enumerated() { button.isSelected = i == index }
        update()
    }

    private func update() {
        if !deleted { buttons.first?.isEnabled = resolution.isComplete(conflict) }
    }

    private func submit(restore: Bool) {
        var r = resolution
        r.restore = restore
        onResolve?(r)
    }
}

/// `.version`: one side of a conflict field. Tap to choose it. The "new
/// value" side holds a text view; editing it chooses it.
private final class VersionButton: UIControl, UITextViewDelegate {
    private let onPick: (String) -> Void
    private let editor: FieldTextView?

    init(title: String, value: JSONValue, onPick: @escaping (String) -> Void) {
        self.onPick = onPick
        editor = nil
        super.init(frame: .zero)
        let text = label(value.isNull ? "—" : value.display, .body)
        text.textColor = Palette.ink
        build(title: title, content: text)
        accessibilityLabel = "\(title): \(text.text ?? "")"
        isAccessibilityElement = true
        addAction(UIAction { [unowned self] _ in self.onPick("") }, for: .touchUpInside)
    }

    init(title: String, editing html: String, onPick: @escaping (String) -> Void) {
        self.onPick = onPick
        let editor = FieldTextView()
        editor.text = html
        editor.accessibilityLabel = title
        editor.textContainerInset = .zero
        editor.textContainer.lineFragmentPadding = 0
        self.editor = editor
        super.init(frame: .zero)
        editor.delegate = self
        build(title: title, content: editor)
        addAction(UIAction { [unowned self] _ in self.editor?.becomeFirstResponder() }, for: .touchUpInside)
    }

    required init?(coder: NSCoder) { fatalError() }

    private func build(title: String, content: UIView) {
        let stack = UIStackView(arrangedSubviews: [label(title, .legend), content])
        stack.axis = .vertical
        stack.spacing = 4
        stack.isUserInteractionEnabled = editor != nil
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 10),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -10),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
        ])
        layer.cornerRadius = Metrics.radiusRow
        layer.cornerCurve = .continuous
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (v: VersionButton, _: UITraitCollection) in v.updateLook() }
        updateLook()
    }

    override var isSelected: Bool { didSet { updateLook() } }
    override var isHighlighted: Bool { didSet { updateLook() } }

    override var accessibilityTraits: UIAccessibilityTraits {
        get { isSelected ? [.button, .selected] : .button }
        set {}
    }

    func textViewDidBeginEditing(_ textView: UITextView) { onPick(textView.text) }
    func textViewDidChange(_ textView: UITextView) { onPick(textView.text) }

    private func updateLook() {
        backgroundColor = isSelected ? Palette.surface : (isHighlighted ? Palette.hover : Palette.sunk)
        layer.borderWidth = isSelected ? 2 : 1
        layer.borderColor = (isSelected ? Palette.ink : Palette.line).resolvedColor(with: traitCollection).cgColor
    }
}
