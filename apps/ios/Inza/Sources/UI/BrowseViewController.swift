// Browse: every card that matches a search, filtered by state with underline
// tabs (`.tabs`) that show their counts. A card opens its front and back;
// its menu edits the note, suspends it, sets its due date, or deletes its
// history, and an archived card can be restored.
//
// The list holds pages of the search, not every match: a collection can
// have hundreds of thousands of cards. The table has a row for every match;
// a page loads when one of its rows is about to show, and only the pages
// near the last one loaded stay in memory.

import InzaCardView
import UIKit

final class BrowseViewController: UITableViewController, UISearchResultsUpdating, UITableViewDataSourcePrefetching {
    /// Rows per page of the search.
    nonisolated static let pageSize = 200
    /// Pages kept on each side of the page loaded last.
    nonisolated static let pagesAround = 2

    /// The tabs, by the core's state filter (nil: every live card).
    private static let tabStates: [(title: String, state: String?)] = [
        ("All", nil), ("New", "new"), ("Learning", "learning"), ("Review", "review"),
        ("Suspended", "suspended"), ("Archived", "archived"),
    ]

    private let deckId: String?
    private let tabs = TabsView(titles: BrowseViewController.tabStates.map(\.title))
    private var state: String? { Self.tabStates[tabs.selected].state }
    private var archived: Bool { state == "archived" }
    private var text = ""
    private var results = SearchResults()
    private var deckTitles: [String: String] = [:]
    /// Bumped by every new search, so a page of an older one is dropped.
    private var generation = 0
    private var pagesLoading: Set<Int> = []
    private var typing: Task<Void, Never>?
    /// The account store (another one in tests).
    var core: AppCore = .shared
    private var searching = false
    /// True while a search or a page of it loads.
    var loading: Bool { searching || !pagesLoading.isEmpty }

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
        tableView.prefetchDataSource = self
        let searchController = UISearchController(searchResultsController: nil)
        searchController.searchResultsUpdater = self
        searchController.obscuresBackgroundDuringPresentation = false
        searchController.searchBar.placeholder = "Search cards"
        navigationItem.searchController = searchController
        navigationItem.hidesSearchBarWhenScrolling = false
        tabs.onSelect = { [weak self] _ in self?.search(fromTop: true) }
        tabs.frame = CGRect(x: 0, y: 0, width: view.bounds.width, height: 44)
        tableView.tableHeaderView = tabs
        NotificationCenter.default.addObserver(self, selector: #selector(refresh), name: AppCore.didChange, object: nil)
        search(fromTop: true)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if tabs.frame.width != tableView.bounds.width {
            tabs.frame.size.width = tableView.bounds.width
            tableView.tableHeaderView = tabs
        }
    }

    // MARK: Search

    /// Searches 0.25 s after the last key: the core runs one call at a
    /// time, so a search per key made the last one wait behind the others.
    func updateSearchResults(for searchController: UISearchController) {
        let text = searchController.searchBar.text ?? ""
        guard text != self.text else { return }
        self.text = text
        typing?.cancel()
        typing = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            self?.search(fromTop: true)
        }
    }

    /// After a change elsewhere: the same search again, at the same place.
    @objc private func refresh() {
        search(fromTop: false)
    }

    /// Runs the search again. `fromTop`: a new search (text or tab), shown
    /// from its first row; else the pages on screen load again in place.
    private func search(fromTop: Bool) {
        generation += 1
        let mine = generation
        pagesLoading = []
        let pages = fromTop ? [0] : Set((tableView.indexPathsForVisibleRows ?? []).map { $0.row / Self.pageSize }).sorted()
        searching = true
        Task {
            do {
                var fresh = SearchResults()
                for number in pages.isEmpty ? [0] : pages {
                    fresh.insert(try await page(number), number: number)
                }
                if deckTitles.isEmpty {
                    deckTitles = Dictionary(try await core.decks().map { ($0.id, $0.title) }, uniquingKeysWith: { a, _ in a })
                }
                guard mine == generation else { return }
                searching = false
                show(fresh, fromTop: fromTop)
            } catch {
                guard mine == generation else { return }
                searching = false
                showError(error, title: "Could not search the cards")
            }
        }
    }

    private func page(_ number: Int) async throws -> SearchPage {
        try await core.search(SearchQuery(deck: deckId, text: text.isEmpty ? nil : text, state: state,
                                          offset: number * Self.pageSize, limit: Self.pageSize))
    }

    private func show(_ fresh: SearchResults, fromTop: Bool) {
        results = fresh
        tabs.setCounts(Self.tabStates.map { results.counts[$0.state ?? "all"] })
        tableView.reloadData()
        if fromTop, results.total > 0 {
            tableView.scrollToRow(at: IndexPath(row: 0, section: 0), at: .top, animated: false)
        }
        tableView.backgroundView = results.total == 0 ? emptyLabel() : nil
    }

    /// Loads the page that holds `row`, unless it is here or on its way.
    private func loadPage(of row: Int) {
        let number = row / Self.pageSize
        guard results.pages[number] == nil, !pagesLoading.contains(number), row < results.total else { return }
        pagesLoading.insert(number)
        let mine = generation
        Task {
            let loaded = try? await page(number)
            guard mine == generation else { return }
            pagesLoading.remove(number)
            guard let loaded else { return }
            let sameTotal = loaded.total == results.total
            results.insert(loaded, number: number)
            guard sameTotal else { return show(results, fromTop: false) }
            let paths = (tableView.indexPathsForVisibleRows ?? []).filter { $0.row / Self.pageSize == number }
            UIView.performWithoutAnimation { tableView.reloadRows(at: paths, with: .none) }
        }
    }

    private func emptyLabel() -> UIView {
        let text = if !self.text.isEmpty { "No cards match “\(self.text)”." } else if archived { "No archived cards." } else { "No cards." }
        let l = label(text, .body)
        l.textAlignment = .center
        return l
    }

    // MARK: Table

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int { results.total }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: CardRowCell.id, for: indexPath) as! CardRowCell
        if let row = results.row(indexPath.row) {
            cell.configure(row, deck: deckId == nil ? deckTitles[row.deckId] : nil)
        } else {
            cell.configureLoading()
            loadPage(of: indexPath.row)
        }
        return cell
    }

    func tableView(_ tableView: UITableView, prefetchRowsAt indexPaths: [IndexPath]) {
        for row in Set(indexPaths.map { $0.row / Self.pageSize * Self.pageSize }) { loadPage(of: row) }
    }

    override func tableView(_ tableView: UITableView, willSelectRowAt indexPath: IndexPath) -> IndexPath? {
        results.row(indexPath.row) == nil ? nil : indexPath
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        guard let row = results.row(indexPath.row) else { return }
        navigationController?.pushViewController(CardPreviewViewController(row: row, archived: archived), animated: true)
    }

    override func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        guard let row = results.row(indexPath.row) else { return nil }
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
        guard let row = results.row(indexPath.row) else { return nil }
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

/// The pages of one search that are in memory, with its totals.
private struct SearchResults {
    var total = 0
    /// Matches per state filter (`all`, `new`, …).
    var counts: [String: Int] = [:]
    private(set) var pages: [Int: [CardRow]] = [:]

    func row(_ index: Int) -> CardRow? {
        let page = pages[index / BrowseViewController.pageSize]
        let offset = index % BrowseViewController.pageSize
        return page.flatMap { offset < $0.count ? $0[offset] : nil }
    }

    /// Takes page `number`, and forgets the pages far from it.
    mutating func insert(_ page: SearchPage, number: Int) {
        total = page.total
        counts = page.counts
        pages[number] = page.rows
        pages = pages.filter { abs($0.key - number) <= BrowseViewController.pagesAround }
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
        badge.isHidden = false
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

    /// A row whose page has not loaded yet: the same height, no text.
    func configureLoading() {
        title.text = " "
        sub.text = " "
        badge.isHidden = true
    }
}
