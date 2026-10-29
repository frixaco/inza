// The archive: decks taken out of study, and notes that a re-import
// removed (DECK §11: removed notes go to the deck's archive with their last
// content and can be restored at any time). Archived cards keep their
// scheduling and history; a restore brings them back to study.

import InzaCardView
import UIKit

final class ArchiveViewController: ScrollingFormViewController {
    struct Content {
        var decks: [DeckInfo]
        /// Archived notes by deck, decks in title order.
        var notes: [(deck: DeckInfo, notes: [JSONValue])]
        var isEmpty: Bool { decks.isEmpty && notes.isEmpty }
    }

    private let core: AppCore

    init(core: AppCore = .shared) {
        self.core = core
        super.init(nibName: nil, bundle: nil)
        title = "Archive"
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Archived decks, and the archived notes of live and archived decks.
    static func load(_ core: AppCore) async throws -> Content {
        let decks = try await core.decks()
            .filter { $0.status != "deleted" }
            .sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
        var notes: [(DeckInfo, [JSONValue])] = []
        for deck in decks {
            let all = try await core.call("deck_notes", ["id": deck.id, "include_archived": true], as: [JSONValue].self)
            let archived = all.filter { $0["status"]?.string == "archived" }
            if !archived.isEmpty { notes.append((deck, archived)) }
        }
        return Content(decks: decks.filter { $0.status == "archived" }, notes: notes)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        NotificationCenter.default.addObserver(self, selector: #selector(reload), name: AppCore.didChange, object: nil)
        reload()
    }

    @objc private func reload() {
        Task {
            do {
                render(try await Self.load(core))
            } catch {
                showError(error, title: "Could not open the archive")
            }
        }
    }

    private func render(_ content: Content) {
        clear()
        if content.isEmpty {
            column.addArrangedSubview(label("Nothing archived", .heading))
            column.addArrangedSubview(label("Archived decks and the notes that an import removed appear here, with their review history. You can restore them at any time.", .body))
            return
        }
        if !content.decks.isEmpty {
            addSection("Archived decks · not in study or counts", content.decks.map { deck in
                settingRow(deck.title, hint: deck.packageId ?? deck.id,
                           control: restoreButton("Restore \(deck.title)") { [core] in
                               try await core.perform("restore_deck", ["id": deck.id])
                           })
            })
        }
        for (deck, notes) in content.notes {
            addSection("Archived notes · \(deck.title)", notes.map { note in
                let key = note["key"]?.string ?? ""
                let id = note["note_id"]?.string ?? key
                let text = Self.preview(note["note"] ?? .null)
                return settingRow(text.isEmpty ? id : text, hint: text.isEmpty ? nil : id,
                                  control: restoreButton("Restore \(id)") { [core] in
                                      try await core.perform("restore_note", ["key": key])
                                  })
            })
        }
    }

    private func restoreButton(_ label: String, _ action: @escaping @Sendable () async throws -> Void) -> InzaButton {
        let button = InzaButton("Restore", size: .sm)
        button.accessibilityLabel = label
        button.addAction(UIAction { [weak self, weak button] _ in
            button?.isEnabled = false
            Task {
                do {
                    try await action()
                    AppCore.localChange()
                } catch {
                    button?.isEnabled = true
                    self?.showError(error, title: "Could not restore")
                }
            }
        }, for: .primaryActionTriggered)
        return button
    }

    /// The first text of a note (its prompt or cloze text), without markup.
    static func preview(_ note: JSONValue) -> String {
        for field in ["prompt", "text", "answer"] {
            let html: String? = switch note[field] {
            case let .string(s)?: s
            case let .array(parts)?: parts.compactMap { $0["html"]?.string }.first
            default: nil
            }
            if let html {
                let text = html.replacingOccurrences(of: "<[^>]+>", with: "", options: .regularExpression)
                    .replacingOccurrences(of: "&lt;", with: "<").replacingOccurrences(of: "&gt;", with: ">")
                    .replacingOccurrences(of: "&amp;", with: "&")
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                if !text.isEmpty { return text }
            }
        }
        return ""
    }
}
