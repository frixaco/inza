// Sync issues (SYNC §8.5). Each open conflict (§6.2, §6.3) shows both
// versions of each field side by side: the value that synced first, which
// the server kept, and the value that synced later. The learner picks one
// per field or writes a new value. A conflict on a deleted record can keep the delete or restore the
// record with the edit. Changes the server rejected (§9.5) are listed
// below, once per reason, with what this device's changes held. The
// first 50 conflicts show; the next come as these are resolved.

import InzaCardView
import UIKit

final class SyncIssuesViewController: ScrollingFormViewController {
    var core: AppCore = .shared

    override init(nibName: String? = nil, bundle: Bundle? = nil) {
        super.init(nibName: nil, bundle: nil)
        title = "Sync issues"
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        NotificationCenter.default.addObserver(self, selector: #selector(reload), name: AppCore.didChange, object: nil)
        reload()
    }

    @objc private func reload() {
        Task {
            do {
                render(try await core.syncIssues())
            } catch {
                showError(error, title: "Could not load the sync issues")
            }
        }
    }

    private func render(_ issues: SyncIssues) {
        clear()
        column.addArrangedSubview(label("When two devices change the same field differently, the first one to sync wins on the server and Inza keeps both versions here. Nothing is overwritten until you choose. Open conflicts do not block study or sync.", .small))
        if issues.conflicts.isEmpty && issues.rejected.isEmpty {
            column.setCustomSpacing(24, after: column.arrangedSubviews.last!)
            column.addArrangedSubview(label("No sync issues", .heading))
            return
        }
        // A card each draws in about 13 ms, again after every resolve: the
        // first ones only, the next come as these are resolved.
        for conflict in issues.conflicts.prefix(Self.conflictLimit) {
            let card = ConflictCard(conflict, wide: traitCollection.horizontalSizeClass == .regular)
            card.onResolve = { [weak self, weak card] resolution in
                card?.setBusy(true)
                self?.resolve(conflict, resolution) { card?.setBusy(false) }
            }
            column.setCustomSpacing(24, after: column.arrangedSubviews.last ?? column)
            column.addArrangedSubview(label(ConflictCard.title(conflict.kind), .legendInk))
            column.addArrangedSubview(card)
        }
        if issues.conflicts.count > Self.conflictLimit {
            column.setCustomSpacing(16, after: column.arrangedSubviews.last ?? column)
            column.addArrangedSubview(label("… and \((issues.conflicts.count - Self.conflictLimit).formatted()) more conflicts", .small))
        }
        if !issues.rejected.isEmpty {
            addSection("Rejected changes · the server kept its value", Self.rejectedRows(issues.rejected))
        }
    }

    /// The most conflict cards drawn at once.
    static let conflictLimit = 50

    /// One row per reason, with the number of changes (an import is a
    /// group of hundreds), and what the changes of this device held
    /// (SYNC §9.5): the server kept its value, so this is the only copy.
    private static func rejectedRows(_ rejected: [SyncIssues.Rejected]) -> [UIView] {
        var reasons: [String] = []
        var byReason: [String: [SyncIssues.Rejected]] = [:]
        for r in rejected {
            if byReason[r.reason] == nil { reasons.append(r.reason) }
            byReason[r.reason, default: []].append(r)
        }
        return reasons.flatMap { reason -> [UIView] in
            let group = byReason[reason] ?? []
            let count = group.count == 1 ? group[0].seq.map { label("#\($0)", .num) } : label("\(group.count.formatted()) changes", .meta)
            var rows = [settingRow(reason, control: count)]
            // Cards follow their notes.
            let lost = group.compactMap(\.lost).filter { $0.recordType != "card" }
            if !lost.isEmpty { rows.append(lostView(lost)) }
            return rows
        }
    }

    private static func lostView(_ lost: [SyncIssues.Lost]) -> UIView {
        var views: [UIView] = [label(lost.count == 1 ? "The change not kept" : "The \(lost.count.formatted()) changes not kept", .legendInk)]
        for change in lost.prefix(50) {
            let id = label("\(change.recordType) · \(change.recordId)", .meta, lines: 1)
            id.lineBreakMode = .byTruncatingMiddle
            views.append(id)
            let text = lostText(change)
            if !text.isEmpty { views.append(label(text, .small)) }
        }
        if lost.count > 50 { views.append(label("… and \((lost.count - 50).formatted()) more", .small)) }
        let stack = UIStackView(arrangedSubviews: views)
        stack.axis = .vertical
        stack.spacing = 4
        stack.isLayoutMarginsRelativeArrangement = true
        stack.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 4, leading: 0, bottom: 12, trailing: 0)
        return stack
    }

    /// The values a lost change held, as `Prompt: … · Answer: …`. The
    /// note type and the import's own bookkeeping (`base…`) are no
    /// content.
    static func lostText(_ lost: SyncIssues.Lost) -> String {
        lost.fields.filter { $0.name != "type" && !$0.name.hasPrefix("base") && !$0.value.isNull }.compactMap { field -> String? in
            let text = field.value.display.replacingOccurrences(of: "\n", with: " ")
            guard !text.isEmpty, text != "—" else { return nil }
            return "\(ConflictCard.fieldName(field.name)): \(text)"
        }.joined(separator: " · ")
    }

    private func resolve(_ conflict: ConflictEntry, _ resolution: ConflictResolution, failed: @escaping () -> Void) {
        Task {
            do {
                try await core.resolve(conflict: conflict.id, resolution)
                AppCore.localChange()
            } catch {
                failed()
                showError(error, title: "Could not resolve the conflict")
            }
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
    private let choose = label("Choose a version of each field.", .meta)
    private var deleted: Bool { conflict.kind == "edit_on_deleted" || conflict.kind == "stale_delete" }

    static func title(_ kind: String) -> String {
        switch kind {
        case "field": "Edited on two devices"
        case "whole_record": "Whole note changed on two devices"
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
        let row = UIStackView(arrangedSubviews: buttons + [choose, UIView()])
        row.spacing = 8
        row.alignment = .center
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
            VersionButton(title: "Kept · synced first", value: field.current) { [weak self] _ in self?.pick(field.fieldId, .current) },
            VersionButton(title: "Not kept · synced later", value: field.proposed) { [weak self] _ in self?.pick(field.fieldId, .proposed) },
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
        let stack = UIStackView(arrangedSubviews: [label(Self.fieldName(field.name), .legendInk), sides])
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

    /// `answer` → `Answer`, `masks/acl` → `Mask acl`.
    static func fieldName(_ name: String) -> String {
        if name.hasPrefix("masks/") { return "Mask \(name.dropFirst(6))" }
        return name.prefix(1).uppercased() + name.dropFirst().replacingOccurrences(of: "_", with: " ")
    }

    private func update() {
        let complete = resolution.isComplete(conflict)
        // On a deleted record, Keep deleted needs no choice.
        if deleted { buttons.last?.isEnabled = complete } else { buttons.first?.isEnabled = complete }
        choose.isHidden = complete
    }

    private func submit(restore: Bool) {
        var r = resolution
        r.restore = restore
        onResolve?(r)
    }
}
