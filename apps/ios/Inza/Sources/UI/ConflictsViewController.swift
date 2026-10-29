// Sync conflicts (SYNC §6.2): each open conflict side by side, the value the
// server kept and the one that came second; the learner chooses. Rejected
// events (§9.5) are listed below them.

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
        reload()
    }

    private struct Issues: Decodable {
        struct Rejected: Decodable { var kind: Int?; var reason: String; var seq: Int64? }
        var rejected: [Rejected]
        var conflicts: [ConflictEntry]
    }

    private func reload() {
        Task {
            do {
                let issues = try await AppCore.shared.call("issues", as: Issues.self)
                render(issues)
            } catch {
                showError(error, title: "Could not load conflicts")
            }
        }
    }

    private func render(_ issues: Issues) {
        clear()
        if issues.conflicts.isEmpty && issues.rejected.isEmpty {
            let heading = label("No conflicts", .heading)
            let body = label("When two devices change the same field differently, both versions appear here and you choose which to keep.", .body)
            column.addArrangedSubview(heading)
            column.addArrangedSubview(body)
            return
        }
        for conflict in issues.conflicts {
            var rows: [UIView] = []
            for field in conflict.fields {
                rows.append(fieldRow(conflict: conflict, field: field))
            }
            if conflict.fields.isEmpty {
                rows.append(settingRow(conflict.kind.replacingOccurrences(of: "_", with: " ")))
            }
            addSection("\(conflict.recordType) · \(conflict.recordId)", rows)
        }
        if !issues.rejected.isEmpty {
            addSection("Changes the server rejected", issues.rejected.map { settingRow($0.reason) })
        }
    }

    private func fieldRow(conflict: ConflictEntry, field: ConflictEntry.Field) -> UIView {
        let stack = UIStackView()
        stack.axis = .vertical
        stack.spacing = 8
        stack.isLayoutMarginsRelativeArrangement = true
        stack.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0)
        stack.addArrangedSubview(label(field.name, .legendInk))
        func side(_ title: String, _ value: JSONValue, choice: String) -> UIView {
            let use = InzaButton(choice == "current" ? "Keep this" : "Use this", kind: .normal, size: .sm) { [weak self] in
                self?.resolve(conflict, field: field.fieldId, choice: choice)
            }
            let box = UIStackView(arrangedSubviews: [label(title, .legend), label(value.display, .body), use])
            box.axis = .vertical
            box.alignment = .leading
            box.spacing = 6
            box.isLayoutMarginsRelativeArrangement = true
            box.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 10, leading: 12, bottom: 10, trailing: 12)
            box.backgroundColor = Palette.sunk
            box.layer.cornerRadius = 8
            return box
        }
        let sides = UIStackView(arrangedSubviews: [
            side("On the server", field.current, choice: "current"),
            side("From another device", field.proposed, choice: "proposed"),
        ])
        sides.axis = traitCollection.horizontalSizeClass == .regular ? .horizontal : .vertical
        sides.distribution = .fillEqually
        sides.spacing = 8
        stack.addArrangedSubview(sides)
        return stack
    }

    private func resolve(_ conflict: ConflictEntry, field: UInt32, choice: String) {
        Task {
            do {
                var choices: [String: any Sendable] = [:]
                for f in conflict.fields {
                    choices[String(f.fieldId)] = ["choice": f.fieldId == field ? choice : "current"]
                }
                try await AppCore.shared.perform("resolve_conflict", ["id": conflict.id, "choices": choices])
                NotificationCenter.default.post(name: AppCore.didChange, object: nil)
                if SyncSettings.isSignedIn { _ = try? await SyncController.shared.sync() }
                reload()
            } catch {
                showError(error, title: "Could not resolve the conflict")
            }
        }
    }
}
