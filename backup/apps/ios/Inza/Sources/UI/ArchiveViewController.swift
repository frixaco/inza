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
            let archived = try await core.archivedNotes(deck: deck.id)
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
                               try await core.restoreDeck(deck.id)
                           })
            })
        }
        for (deck, notes) in content.notes {
            // A row each for thousands of notes took the main thread for
            // minutes (it lays out again after every sync): the first ones
            // only; the next show as these are restored.
            var rows = notes.prefix(Self.notesPerDeck).map { note in
                let key = note["key"]?.string ?? ""
                let id = note["note_id"]?.string ?? key
                let text = Self.preview(note["note"] ?? .null)
                return settingRow(text.isEmpty ? id : text, hint: text.isEmpty ? nil : id,
                                  control: restoreButton("Restore \(id)") { [core] in
                                      try await core.restoreNote(key: key)
                                  })
            }
            if notes.count > Self.notesPerDeck {
                rows.append(settingRow("… and \((notes.count - Self.notesPerDeck).formatted()) more"))
            }
            addSection("Archived notes · \(deck.title)", rows)
        }
    }

    /// The most archived notes drawn per deck.
    static let notesPerDeck = 50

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
                    self?.showError(error, title: "Could not restore it")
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
            if let text = html.map(HTMLText.plain), !text.isEmpty { return text }
        }
        return ""
    }
}
