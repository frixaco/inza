// What Browse and the card preview can do to one card: edit its note,
// suspend it, set its due date, delete its review history, or restore an
// archived one. Each is a local change that syncs.

import UIKit

@MainActor
enum CardActions {
    static func setSuspended(_ row: CardRow, _ suspended: Bool) async throws {
        try await AppCore.shared.perform("suspend", ["cards": [row.cardId], "suspended": suspended])
        AppCore.localChange()
    }

    static func restore(_ row: CardRow) async throws {
        try await AppCore.shared.perform("restore_note", ["key": row.noteKey])
        AppCore.localChange()
    }

    /// SYNC §5.2 `schedule_set`: `spec` is days from today, such as `0`,
    /// `1-7` (a random day in the range) or `5!` (also the interval).
    static func setDue(_ row: CardRow, _ spec: String) async throws {
        try await AppCore.shared.perform("set_due", ["cards": [row.cardId], "spec": spec])
        AppCore.localChange()
    }

    /// SYNC §5.2 `review_history_delete`: permanent, after the learner
    /// confirmed (ABOUT, DECK §11). The card is new again (SYNC §7).
    static func deleteHistory(_ row: CardRow) async throws {
        try await AppCore.shared.perform("delete_review_history", ["cards": [row.cardId], "confirm": true])
        AppCore.localChange()
    }

    /// Asks for the due date and sets it; a wrong text shows the core's
    /// message, which names the forms.
    private static func askDue(_ row: CardRow, from presenter: UIViewController, act: @escaping (String, @escaping () async throws -> Void) -> Void) {
        let alert = UIAlertController(title: "Set due date", message: "Days from today: 0 is today, 1-7 is a random day in that range. Add ! to set the interval too, as in 5!.", preferredStyle: .alert)
        alert.addTextField { field in
            field.placeholder = "0"
            field.keyboardType = .numbersAndPunctuation
            field.accessibilityLabel = "Days from today"
        }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Set", style: .default) { [weak alert] _ in
            let spec = alert?.textFields?.first?.text ?? ""
            act("Could not set the due date") { try await setDue(row, spec.isEmpty ? "0" : spec) }
        })
        presenter.present(alert, animated: true)
    }

    private static func confirmDeleteHistory(_ row: CardRow, from presenter: UIViewController, act: @escaping (String, @escaping () async throws -> Void) -> Void) {
        let alert = UIAlertController(title: "Delete review history?", message: "Every review of this card is deleted on all devices, and the card is new again. This cannot be undone.", preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Delete history", style: .destructive) { _ in
            act("Could not delete the review history") { try await deleteHistory(row) }
        })
        presenter.present(alert, animated: true)
    }

    /// Edit note, Suspend, Set due date and Delete review history, or
    /// Restore for an archived card.
    /// `done` runs after a change succeeds or the editor saves.
    static func menu(_ row: CardRow, archived: Bool, from presenter: UIViewController?, done: (() -> Void)? = nil) -> [UIMenuElement] {
        @MainActor func act(_ failure: String, _ body: @escaping () async throws -> Void) {
            Task {
                do {
                    try await body()
                    done?()
                } catch {
                    presenter?.showError(error, title: failure)
                }
            }
        }
        if archived {
            return [UIAction(title: "Restore note", image: UIImage(systemName: "arrow.uturn.backward")) { _ in
                act("Could not restore the note") { try await restore(row) }
            }]
        }
        return [
            UIAction(title: "Edit note", image: UIImage(systemName: "pencil")) { _ in
                if let presenter { NoteEditorViewController.present(key: row.noteKey, from: presenter, onSaved: done) }
            },
            UIAction(title: row.suspended ? "Unsuspend" : "Suspend", image: UIImage(systemName: row.suspended ? "play" : "pause")) { _ in
                act("Could not change the card") { try await setSuspended(row, !row.suspended) }
            },
            UIAction(title: "Set due date…", image: UIImage(systemName: "calendar")) { _ in
                if let presenter { askDue(row, from: presenter, act: act) }
            },
            UIMenu(options: .displayInline, children: [
                UIAction(title: "Delete review history…", image: UIImage(systemName: "trash"), attributes: .destructive) { _ in
                    if let presenter { confirmDeleteHistory(row, from: presenter, act: act) }
                },
            ]),
        ]
    }
}
