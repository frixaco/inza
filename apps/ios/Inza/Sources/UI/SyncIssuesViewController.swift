// Sync issues (SYNC §8.5). Each open conflict (§6.2, §6.3) shows both
// versions of each field side by side: the value the server kept and the
// value that came second. The learner picks one per field or writes a new
// value. A conflict on a deleted record can keep the delete or restore the
// record with the edit. Changes the server rejected (§9.5) are listed
// below.

import InzaCardView
import UIKit

final class SyncIssuesViewController: ScrollingFormViewController {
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
                render(try await AppCore.shared.syncIssues())
            } catch {
                showError(error, title: "Could not load the sync issues")
            }
        }
    }

    private func render(_ issues: SyncIssues) {
        clear()
        if issues.conflicts.isEmpty && issues.rejected.isEmpty {
            column.addArrangedSubview(label("No sync issues", .heading))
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
                try await AppCore.shared.resolve(conflict: conflict.id, resolution)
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
