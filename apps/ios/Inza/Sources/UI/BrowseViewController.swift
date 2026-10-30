// Browse: search every card by text, filtered by state with underline
// tabs (`.tabs`). A card opens its front and back. Each card can open its
// note in the editor and be suspended; archived cards (notes removed by a
// re-import, or answered cards of a deleted note) can be restored.

import InzaCardView
import UIKit

final class BrowseViewController: UITableViewController, UISearchResultsUpdating {
    private let deckId: String?
    private var rows: [CardRow] = []
    private var deckTitles: [String: String] = [:]
    private let tabs = TabsView(titles: ["All", "New", "Learning", "Review", "Suspended", "Archived"])
    private let states: [String?] = [nil, "new", "learning", "review", "suspended", "archived"]
    private var archived: Bool { states[tabs.selected] == "archived" }
    private var query = ""
    private var generation = 0
    /// The account store (another one in tests).
    var core: AppCore = .shared
    /// True while a search runs.
    private(set) var loading = false

    init(deckId: String?) {
        self.deckId = deckId
        super.init(style: .plain)
        title = "Browse"
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        tableView.backgroundColor = Palette.bg
        tableView.register(CardRowCell.self, forCellReuseIdentifier: CardRowCell.id)
        tableView.separatorColor = Palette.line
        tableView.cellLayoutMarginsFollowReadableWidth = true
        let search = UISearchController(searchResultsController: nil)
        search.searchResultsUpdater = self
        search.obscuresBackgroundDuringPresentation = false
        search.searchBar.placeholder = "Search cards"
        navigationItem.searchController = search
        navigationItem.hidesSearchBarWhenScrolling = false
        tabs.onSelect = { [weak self] _ in self?.reload() }
        tabs.frame = CGRect(x: 0, y: 0, width: view.bounds.width, height: 44)
        tableView.tableHeaderView = tabs
        NotificationCenter.default.addObserver(self, selector: #selector(reload), name: AppCore.didChange, object: nil)
        reload()
    }

    private var typing: Task<Void, Never>?

    /// Searches 0.25 s after the last key: each search reads every card,
    /// and the core runs one call at a time, so a search per key made the
    /// last one wait behind all the others.
    func updateSearchResults(for searchController: UISearchController) {
        let text = searchController.searchBar.text ?? ""
        guard text != query else { return }
        query = text
        typing?.cancel()
        typing = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            self?.reload()
        }
    }

    @objc private func reload() {
        generation += 1
        let mine = generation
        var q: [String: any Sendable] = ["limit": 500]
        if let deckId { q["deck"] = deckId }
        if !query.isEmpty { q["text"] = query }
        if let state = states[tabs.selected] { q["state"] = state }
        let args: [String: any Sendable] = ["query": q]
        loading = true
        Task {
            do {
                let rows = try await core.call("search", args, as: SearchPage.self).rows
                if deckTitles.isEmpty {
                    deckTitles = Dictionary((try? await core.decks())?.map { ($0.id, $0.title) } ?? [], uniquingKeysWith: { a, _ in a })
                }
                guard mine == generation else { return }
                loading = false
                self.rows = rows
                tableView.reloadData()
                tableView.backgroundView = rows.isEmpty ? emptyLabel() : nil
            } catch {
                if mine == generation { loading = false }
                showError(error, title: "Search failed")
            }
        }
    }

    private func emptyLabel() -> UIView {
        let text = if !query.isEmpty { "No cards match “\(query)”." } else if archived { "No archived cards." } else { "No cards." }
        let l = label(text, .body)
        l.textAlignment = .center
        return l
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if tabs.frame.width != tableView.bounds.width {
            tabs.frame.size.width = tableView.bounds.width
            tableView.tableHeaderView = tabs
        }
    }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int { rows.count }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: CardRowCell.id, for: indexPath) as! CardRowCell
        let row = rows[indexPath.row]
        cell.configure(row, deck: deckId == nil ? deckTitles[row.deckId] : nil)
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        navigationController?.pushViewController(CardPreviewViewController(row: rows[indexPath.row], archived: archived), animated: true)
    }

    override func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        let row = rows[indexPath.row]
        let action = archived
            ? UIContextualAction(style: .normal, title: "Restore") { [weak self] _, _, done in
                self?.run("Could not restore the note", done) { try await CardActions.restore(row) }
            }
            : UIContextualAction(style: .normal, title: row.suspended ? "Unsuspend" : "Suspend") { [weak self] _, _, done in
                self?.run("Could not change the card", done) { try await CardActions.setSuspended(row, !row.suspended) }
            }
        action.backgroundColor = Palette.ink2
        return UISwipeActionsConfiguration(actions: [action])
    }

    override func tableView(_ tableView: UITableView, contextMenuConfigurationForRowAt indexPath: IndexPath, point: CGPoint) -> UIContextMenuConfiguration? {
        let row = rows[indexPath.row]
        let archived = archived
        return UIContextMenuConfiguration(actionProvider: { [weak self] _ in
            UIMenu(children: CardActions.menu(row, archived: archived, from: self))
        })
    }

    private func run(_ failure: String, _ done: @escaping (Bool) -> Void, _ body: @escaping () async throws -> Void) {
        Task {
            do {
                try await body()
                done(true)
            } catch {
                done(false)
                showError(error, title: failure)
            }
        }
    }
}

/// What the browser can do to one card. Each one is a local change that
/// syncs.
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

private final class CardRowCell: UITableViewCell {
    static let id = "card"
    private let title = label(nil, .body, lines: 2)
    private let sub = label(nil, .meta)
    private let badge = Badge("")

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = Palette.bg
        title.textColor = Palette.ink
        title.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.card(17))
        let text = UIStackView(arrangedSubviews: [title, sub])
        text.axis = .vertical
        text.spacing = 2
        let row = UIStackView(arrangedSubviews: [text, badge])
        row.alignment = .center
        row.spacing = 12
        row.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(row)
        let m = contentView.layoutMarginsGuide
        NSLayoutConstraint.activate([
            row.topAnchor.constraint(equalTo: m.topAnchor, constant: 4),
            row.bottomAnchor.constraint(equalTo: m.bottomAnchor, constant: -4),
            row.leadingAnchor.constraint(equalTo: m.leadingAnchor),
            row.trailingAnchor.constraint(equalTo: m.trailingAnchor),
        ])
        let selected = UIView()
        selected.backgroundColor = Palette.hover
        selectedBackgroundView = selected
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(_ row: CardRow, deck: String?) {
        title.text = row.sortField.isEmpty ? row.noteKey : row.sortField
        var parts: [String] = []
        if let deck { parts.append(deck) }
        if !row.variant.isEmpty { parts.append(row.variant) }
        if row.phase == .review { parts.append("every \(Interval.format(TimeInterval(row.intervalDays) * 86_400))") }
        if !row.tags.isEmpty { parts.append(row.tags.joined(separator: " ")) }
        sub.text = parts.joined(separator: " · ")
        if row.suspended {
            badge.set("suspended", tone: .suspended)
        } else {
            switch row.phase {
            case .new: badge.set("new", tone: .new)
            case .learning, .relearning: badge.set("learning", tone: .learn)
            case .review: badge.set("review", tone: .review)
            }
        }
    }
}

/// `.tabs`: underline tabs; the selected one is underlined in ink. They
/// scroll sideways when they do not fit.
final class TabsView: UIScrollView {
    private var buttons: [UIButton] = []
    private let underline = UIView()
    private let rule = UIView()
    private(set) var selected = 0
    var onSelect: ((Int) -> Void)?

    init(titles: [String]) {
        super.init(frame: .zero)
        backgroundColor = Palette.bg
        showsHorizontalScrollIndicator = false
        alwaysBounceHorizontal = false
        rule.backgroundColor = Palette.line
        addSubview(rule)
        for (i, title) in titles.enumerated() {
            let b = UIButton(type: .custom)
            b.setTitle(title, for: .normal)
            b.titleLabel?.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(15, weight: 500), maximumPointSize: 20)
            b.addAction(UIAction { [weak self] _ in self?.select(i) }, for: .primaryActionTriggered)
            b.accessibilityTraits.insert(.button)
            buttons.append(b)
            addSubview(b)
        }
        underline.backgroundColor = Palette.ink
        addSubview(underline)
        update()
    }

    required init?(coder: NSCoder) { fatalError() }

    func select(_ index: Int) {
        guard index != selected else { return }
        selected = index
        update()
        setNeedsLayout()
        layoutIfNeeded()
        scrollRectToVisible(buttons[index].frame.insetBy(dx: -24, dy: 0), animated: true)
        onSelect?(index)
    }

    private func update() {
        for (i, b) in buttons.enumerated() {
            b.setTitleColor(i == selected ? Palette.ink : Palette.ink3, for: .normal)
            b.accessibilityTraits = i == selected ? [.button, .selected] : .button
        }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let inset = max(16, readableContentGuide.layoutFrame.minX)
        var x = inset - 7
        for b in buttons {
            let w = ceil(b.intrinsicContentSize.width) + 14
            b.frame = CGRect(x: x, y: 0, width: w, height: bounds.height - 1)
            x += w
        }
        contentSize = CGSize(width: x + inset - 7, height: bounds.height)
        rule.frame = CGRect(x: 0, y: bounds.height - 1, width: max(bounds.width, contentSize.width), height: 1)
        let s = buttons[selected].frame
        underline.frame = CGRect(x: s.minX, y: bounds.height - 2, width: s.width, height: 2)
    }
}

/// One card's front and back, read-only.
final class CardPreviewViewController: ScrollingFormViewController {
    private let row: CardRow
    private let media = CoreMediaProvider()

    private let archived: Bool

    init(row: CardRow, archived: Bool) {
        self.row = row
        self.archived = archived
        super.init(nibName: nil, bundle: nil)
        title = row.variant.isEmpty ? "Card" : "Card \(row.variant)"
        navigationItem.largeTitleDisplayMode = .never
        maxWidth = 680
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        // After a change the list is current again and this card is not.
        let menu = UIMenu(children: CardActions.menu(row, archived: archived, from: self) { [weak self] in
            self?.navigationController?.popViewController(animated: true)
        })
        navigationItem.rightBarButtonItem = UIBarButtonItem(title: "Card actions", image: UIImage(systemName: "ellipsis"), menu: menu)
        media.presenter = self
        Task {
            do {
                let front = try await AppCore.shared.show(card: row.cardId, back: false)
                let back = try await AppCore.shared.show(card: row.cardId, back: true)
                media.media = back.media
                for (title, shown) in [("Front", front), ("Back", back)] {
                    column.addArrangedSubview(sectionHeader(title))
                    var config = CardConfiguration()
                    config.math = CoreMathRenderer.shared
                    config.media = media
                    let card = CardView(card: shown.card, configuration: config)
                    column.addArrangedSubview(card)
                    column.setCustomSpacing(24, after: card)
                }
                let info = label("\(row.noteKey) · \(row.reps) reviews · \(row.lapses) lapses", .meta)
                column.addArrangedSubview(info)
            } catch {
                showError(error, title: "Could not show the card")
            }
        }
    }
}
