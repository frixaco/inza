// What Browse and the card preview can do to cards (Anki's browser
// actions): edit the note, suspend, set the due date, reposition new cards,
// forget, delete review history, or restore an archived card's note. Each
// is a local change that syncs.

import UIKit

@MainActor
enum CardActions {
    /// Runs a change of the account; on success it syncs and `done` runs,
    /// on failure an alert titled `failure` says why.
    private static func act(_ failure: String, from presenter: UIViewController?, done: (() -> Void)?,
                            _ body: @escaping (AppCore) async throws -> Void) {
        Task {
            do {
                try await body(AppCore.shared)
                AppCore.localChange()
                done?()
            } catch {
                presenter?.showError(error, title: failure)
            }
        }
    }

    private static func count(_ n: Int) -> String { "\(n.formatted()) card\(n == 1 ? "" : "s")" }

    /// Asks for the due date and sets it; a wrong text shows the core's
    /// message, which names the forms.
    static func askDue(_ cards: [String], from presenter: UIViewController, done: (() -> Void)?) {
        let alert = UIAlertController(title: "Set due date", message: "Days from today: 0 is today, 1-7 is a random day in that range. Add ! to set the interval too, as in 5!.", preferredStyle: .alert)
        alert.addTextField { field in
            field.placeholder = "0"
            field.keyboardType = .numbersAndPunctuation
            field.accessibilityLabel = "Days from today"
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Set", style: .default) { [weak alert, weak presenter] _ in
            let spec = alert?.textFields?.first?.text ?? ""
            act("Could not set the due date", from: presenter, done: done) { try await $0.setDue(cards: cards, spec: spec.isEmpty ? "0" : spec) }
        })
        presenter.present(alert, animated: true)
    }

    /// New cards only: positions from a start, with a step, in their order
    /// or shuffled; other new cards can move back to make room.
    static func askPosition(_ cards: [String], from presenter: UIViewController, done: (() -> Void)?) {
        let form = RepositionViewController(count: cards.count) { [weak presenter] spec in
            act("Could not reposition the cards", from: presenter, done: done) { try await $0.reposition(cards: cards, spec) }
        }
        let nav = UINavigationController(rootViewController: form)
        nav.modalPresentationStyle = .formSheet
        nav.sheetPresentationController?.detents = [.medium(), .large()]
        presenter.present(nav, animated: true)
    }

    /// The cards become new again; their review history stays.
    static func askForget(_ cards: [String], from presenter: UIViewController, done: (() -> Void)?) {
        let alert = UIAlertController(title: "Forget \(count(cards.count))?", message: "The cards become new again. Their review history stays.", preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        for (title, reset) in [("Forget", false), ("Forget and reset counts", true)] {
            alert.addAction(UIAlertAction(title: title, style: .default) { [weak presenter] _ in
                act("Could not forget the cards", from: presenter, done: done) { try await $0.forget(cards: cards, resetCounts: reset) }
            })
        }
        presenter.present(alert, animated: true)
    }

    private static func confirmDeleteHistory(_ cards: [String], from presenter: UIViewController, done: (() -> Void)?) {
        let alert = UIAlertController(title: "Delete review history?", message: "Every review of this card is deleted on all devices, and the card is new again. This cannot be undone.", preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Delete history", style: .destructive) { [weak presenter] _ in
            act("Could not delete the review history", from: presenter, done: done) { try await $0.deleteReviewHistory(cards: cards) }
        })
        presenter.present(alert, animated: true)
    }

    /// Unsuspend when any of the cards is suspended, else Suspend.
    static func suspendAction(_ rows: [CardRow], from presenter: UIViewController?, done: (() -> Void)?) -> UIAction {
        let suspended = rows.contains { $0.suspended }
        return UIAction(title: suspended ? "Unsuspend" : "Suspend", image: UIImage(systemName: suspended ? "play" : "pause")) { _ in
            act("Could not change the card", from: presenter, done: done) { try await $0.suspend(cards: rows.map(\.cardId), !suspended) }
        }
    }

    /// The menu of one card: Edit note, Suspend, Set due date, Reposition
    /// (a new card), Forget and Delete review history; Restore note for an
    /// archived card. `done` runs after a change succeeds or the editor
    /// saves.
    static func menu(_ row: CardRow, archived: Bool, from presenter: UIViewController?, done: (() -> Void)? = nil) -> [UIMenuElement] {
        if archived {
            return [UIAction(title: "Restore note", image: UIImage(systemName: "arrow.uturn.backward")) { _ in
                act("Could not restore the note", from: presenter, done: done) { try await $0.restoreNote(key: row.noteKey) }
            }]
        }
        let card = [row.cardId]
        var schedule: [UIMenuElement] = [
            UIAction(title: "Set due date…", image: UIImage(systemName: "calendar")) { _ in
                if let presenter { askDue(card, from: presenter, done: done) }
            },
        ]
        if row.phase == .new {
            schedule.append(UIAction(title: "Reposition…", image: UIImage(systemName: "arrow.up.arrow.down")) { _ in
                if let presenter { askPosition(card, from: presenter, done: done) }
            })
        }
        schedule.append(UIAction(title: "Forget…", image: UIImage(systemName: "arrow.counterclockwise")) { _ in
            if let presenter { askForget(card, from: presenter, done: done) }
        })
        return [
            UIAction(title: "Edit note", image: UIImage(systemName: "pencil")) { _ in
                if let presenter { NoteEditorViewController.present(key: row.noteKey, from: presenter, onSaved: done) }
            },
            suspendAction([row], from: presenter, done: done),
            UIMenu(options: .displayInline, children: schedule),
            UIMenu(options: .displayInline, children: [
                UIAction(title: "Delete review history…", image: UIImage(systemName: "trash"), attributes: .destructive) { _ in
                    if let presenter { confirmDeleteHistory(card, from: presenter, done: done) }
                },
            ]),
        ]
    }
}

/// Reposition new cards: start, step, shuffle, and whether other new cards
/// move back (core `reposition`).
final class RepositionViewController: ScrollingFormViewController {
    private let count: Int
    private let onApply: (RepositionSpec) -> Void
    private let start = NumberField(value: 1, range: 1...999_999)
    private let step = NumberField(value: 1, range: 1...9999)
    private var randomize = false
    private var shift = false

    init(count: Int, onApply: @escaping (RepositionSpec) -> Void) {
        self.count = count
        self.onApply = onApply
        super.init(nibName: nil, bundle: nil)
        title = "Reposition"
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        navigationItem.leftBarButtonItem = UIBarButtonItem(systemItem: .cancel, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })
        start.accessibilityLabel = "Start position"
        step.accessibilityLabel = "Step"
        for field in [start, step] { field.widthAnchor.constraint(equalToConstant: 120).isActive = true }
        addSection("\(count.formatted()) new card\(count == 1 ? "" : "s")", [
            settingRow("Start at", hint: "1 is the first new card", control: start),
            settingRow("Step", control: step),
            settingRow("Randomize order", control: inzaSwitch(false, label: "Randomize order") { [weak self] in self?.randomize = $0 }),
            settingRow("Shift other new cards", hint: "Other new cards at or after the start move back",
                       control: inzaSwitch(false, label: "Shift other new cards") { [weak self] in self?.shift = $0 }),
        ])
        column.setCustomSpacing(16, after: column.arrangedSubviews.last!)
        column.addArrangedSubview(InzaButton("Reposition", kind: .solid, size: .lg) { [weak self] in self?.apply() })
    }

    private func apply() {
        view.endEditing(true)
        onApply(RepositionSpec(start: Int(start.value) - 1, step: Int(step.value), randomize: randomize,
                               seed: UInt32.random(in: 0...UInt32.max), shiftExisting: shift))
        dismiss(animated: true)
    }
}
