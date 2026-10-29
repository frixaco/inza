// Browse: search every card by text, filtered by state with underline
// tabs (`.tabs`). A card opens its front and back.

import InzaCardView
import UIKit

final class BrowseViewController: UITableViewController, UISearchResultsUpdating {
    private let deckId: String?
    private var rows: [CardRow] = []
    private var deckTitles: [String: String] = [:]
    private let tabs = TabsView(titles: ["All", "New", "Learning", "Review", "Suspended"])
    private let states: [String?] = [nil, "new", "learning", "review", "suspended"]
    private var query = ""
    private var generation = 0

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
        reload()
    }

    func updateSearchResults(for searchController: UISearchController) {
        let text = searchController.searchBar.text ?? ""
        guard text != query else { return }
        query = text
        reload()
    }

    private func reload() {
        generation += 1
        let mine = generation
        var q: [String: any Sendable] = ["limit": 500]
        if let deckId { q["deck"] = deckId }
        if !query.isEmpty { q["text"] = query }
        if let state = states[tabs.selected] { q["state"] = state }
        let args: [String: any Sendable] = ["query": q]
        Task {
            do {
                let rows = try await AppCore.shared.call("search", args, as: [CardRow].self)
                if deckTitles.isEmpty {
                    deckTitles = Dictionary((try? await AppCore.shared.decks())?.map { ($0.id, $0.title) } ?? [], uniquingKeysWith: { a, _ in a })
                }
                guard mine == generation else { return }
                self.rows = rows
                tableView.reloadData()
                tableView.backgroundView = rows.isEmpty ? emptyLabel() : nil
            } catch {
                showError(error, title: "Search failed")
            }
        }
    }

    private func emptyLabel() -> UIView {
        let l = label(query.isEmpty ? "No cards." : "No cards match “\(query)”.", .body)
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
        navigationController?.pushViewController(CardPreviewViewController(row: rows[indexPath.row]), animated: true)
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

/// `.tabs`: underline tabs; the selected one is underlined in ink.
final class TabsView: UIView {
    private var buttons: [UIButton] = []
    private let underline = UIView()
    private let rule = UIView()
    private(set) var selected = 0
    var onSelect: ((Int) -> Void)?

    init(titles: [String]) {
        super.init(frame: .zero)
        backgroundColor = Palette.bg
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
        rule.frame = CGRect(x: 0, y: bounds.height - 1, width: bounds.width, height: 1)
        let s = buttons[selected].frame
        underline.frame = CGRect(x: s.minX, y: bounds.height - 2, width: s.width, height: 2)
    }
}

/// One card's front and back, read-only.
final class CardPreviewViewController: ScrollingFormViewController {
    private let row: CardRow
    private let media = CoreMediaProvider()

    init(row: CardRow) {
        self.row = row
        super.init(nibName: nil, bundle: nil)
        title = row.variant.isEmpty ? "Card" : "Card \(row.variant)"
        navigationItem.largeTitleDisplayMode = .never
        maxWidth = 680
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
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
