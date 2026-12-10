// Browse: every card that matches a search, filtered by state with underline
// tabs (`.tabs`) that show their counts. A card opens its front and back;
// its menu edits the note and has the card actions (`CardActions`), and an
// archived card can be restored. Select picks several cards for the
// actions in the Actions menu: suspend, set due date, reposition, forget.
//
// The list holds pages of the search, not every match: a collection can
// have hundreds of thousands of cards. The list has an item for every match;
// a page loads when one of its items is about to show, and only the pages
// near the last one loaded stay in memory. It is a collection view, not a
// table: a table hands every row to accessibility, so each UI test query
// walked all of them (25 s with 20 000 cards); a collection view hands
// over only the items near the screen.

import InzaCardView
import UIKit

final class BrowseViewController: UICollectionViewController, UISearchResultsUpdating, UICollectionViewDataSourcePrefetching {
    /// Items per page of the search.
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
    /// While selecting: the chosen cards by ID. A card stays chosen when
    /// its page leaves memory or the list loads again.
    private var selected: [String: CardRow] = [:]
    private lazy var selectItem = UIBarButtonItem(title: "Select", primaryAction: UIAction { [weak self] _ in self?.setEditing(true, animated: true) })

    init(deckId: String?) {
        self.deckId = deckId
        super.init(collectionViewLayout: UICollectionViewLayout())
        title = "Browse"
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        collectionView.collectionViewLayout = makeLayout()
        collectionView.backgroundColor = Palette.bg
        collectionView.register(CardRowCell.self, forCellWithReuseIdentifier: CardRowCell.id)
        collectionView.register(TabsHeader.self, forSupplementaryViewOfKind: UICollectionView.elementKindSectionHeader,
                                withReuseIdentifier: TabsHeader.id)
        collectionView.prefetchDataSource = self
        let searchController = UISearchController(searchResultsController: nil)
        searchController.searchResultsUpdater = self
        searchController.obscuresBackgroundDuringPresentation = false
        searchController.searchBar.placeholder = "Search cards"
        navigationItem.searchController = searchController
        navigationItem.hidesSearchBarWhenScrolling = false
        tabs.onSelect = { [weak self] _ in
            self?.setEditing(false, animated: true)
            self?.search(fromTop: true)
        }
        collectionView.allowsMultipleSelectionDuringEditing = true
        navigationItem.rightBarButtonItems = [selectItem]
        NotificationCenter.default.addObserver(self, selector: #selector(refresh), name: AppCore.didChange, object: nil)
        search(fromTop: true)
    }

    /// A plain list with line separators and the tabs as its header,
    /// which scrolls with the list. Swiping a card suspends or restores it.
    private func makeLayout() -> UICollectionViewLayout {
        var list = UICollectionLayoutListConfiguration(appearance: .plain)
        list.backgroundColor = Palette.bg
        list.headerMode = .supplementary
        list.headerTopPadding = 0
        list.separatorConfiguration.color = Palette.line
        list.trailingSwipeActionsConfigurationProvider = { [weak self] path in self?.swipeActions(for: path) }
        return UICollectionViewCompositionalLayout { _, environment in
            let section = NSCollectionLayoutSection.list(using: list, layoutEnvironment: environment)
            for header in section.boundarySupplementaryItems { header.pinToVisibleBounds = false }
            return section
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
        let pages = fromTop ? [0] : Set(collectionView.indexPathsForVisibleItems.map { $0.item / Self.pageSize }).sorted()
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
        selectItem.isHidden = archived
        collectionView.reloadData()
        if fromTop {
            collectionView.setContentOffset(CGPoint(x: 0, y: -collectionView.adjustedContentInset.top), animated: false)
        }
        collectionView.backgroundView = results.total == 0 ? emptyLabel() : nil
    }

    /// Loads the page that holds `item`, unless it is here or on its way.
    private func loadPage(of item: Int) {
        let number = item / Self.pageSize
        guard results.pages[number] == nil, !pagesLoading.contains(number), item < results.total else { return }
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
            collectionView.reconfigureItems(at: collectionView.indexPathsForVisibleItems.filter { $0.item / Self.pageSize == number })
        }
    }

    private func emptyLabel() -> UIView {
        let text = if !self.text.isEmpty { "No cards match “\(self.text)”." } else if archived { "No archived cards." } else { "No cards." }
        let l = label(text, .body)
        l.textAlignment = .center
        return l
    }

    // MARK: List

    override func collectionView(_ collectionView: UICollectionView, numberOfItemsInSection section: Int) -> Int { results.total }

    override func collectionView(_ collectionView: UICollectionView, cellForItemAt indexPath: IndexPath) -> UICollectionViewCell {
        let cell = collectionView.dequeueReusableCell(withReuseIdentifier: CardRowCell.id, for: indexPath) as! CardRowCell
        if let row = results.row(indexPath.item) {
            cell.configure(row, deck: deckId == nil ? deckTitles[row.deckId] : nil, archived: archived)
        } else {
            cell.configureLoading()
            loadPage(of: indexPath.item)
        }
        return cell
    }

    override func collectionView(_ collectionView: UICollectionView, viewForSupplementaryElementOfKind kind: String,
                                 at indexPath: IndexPath) -> UICollectionReusableView {
        let header = collectionView.dequeueReusableSupplementaryView(ofKind: kind, withReuseIdentifier: TabsHeader.id, for: indexPath) as! TabsHeader
        header.show(tabs)
        return header
    }

    func collectionView(_ collectionView: UICollectionView, prefetchItemsAt indexPaths: [IndexPath]) {
        for item in Set(indexPaths.map { $0.item / Self.pageSize * Self.pageSize }) { loadPage(of: item) }
    }

    override func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        results.row(indexPath.item) != nil
    }

    override func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        guard let row = results.row(indexPath.item) else { return }
        if isEditing {
            selected[row.cardId] = row
            return updateSelection()
        }
        collectionView.deselectItem(at: indexPath, animated: true)
        navigationController?.pushViewController(CardPreviewViewController(row: row, archived: archived), animated: true)
    }

    override func collectionView(_ collectionView: UICollectionView, didDeselectItemAt indexPath: IndexPath) {
        guard isEditing, let row = results.row(indexPath.item) else { return }
        selected[row.cardId] = nil
        updateSelection()
    }

    override func collectionView(_ collectionView: UICollectionView, willDisplay cell: UICollectionViewCell, forItemAt indexPath: IndexPath) {
        guard isEditing, let id = results.row(indexPath.item)?.cardId, selected[id] != nil else { return }
        collectionView.selectItem(at: indexPath, animated: false, scrollPosition: [])
    }

    // MARK: Select

    override func setEditing(_ editing: Bool, animated: Bool) {
        guard editing != isEditing else { return }
        super.setEditing(editing, animated: animated)
        selected = [:]
        updateSelection()
    }

    /// The title says how many cards are chosen; Actions has what can be
    /// done to them (Reposition only when all are new).
    private func updateSelection() {
        guard isEditing else {
            title = "Browse"
            navigationItem.rightBarButtonItems = [selectItem]
            return
        }
        let rows = Array(selected.values)
        title = rows.isEmpty ? "Select cards" : "\(rows.count.formatted()) selected"
        let cards = rows.map(\.cardId)
        let done: () -> Void = { [weak self] in self?.setEditing(false, animated: true) }
        let allNew = !rows.isEmpty && rows.allSatisfy { $0.phase == .new }
        let actions = UIBarButtonItem(title: "Actions", menu: UIMenu(children: [
            CardActions.suspendAction(rows, from: self, done: done),
            UIAction(title: "Set due date…", image: UIImage(systemName: "calendar")) { [weak self] _ in
                if let self { CardActions.askDue(cards, from: self, done: done) }
            },
            UIAction(title: "Reposition…", image: UIImage(systemName: "arrow.up.arrow.down"), attributes: allNew ? [] : .disabled) { [weak self] _ in
                if let self { CardActions.askPosition(cards, from: self, done: done) }
            },
            UIAction(title: "Forget…", image: UIImage(systemName: "arrow.counterclockwise")) { [weak self] _ in
                if let self { CardActions.askForget(cards, from: self, done: done) }
            },
        ]))
        actions.isEnabled = !rows.isEmpty
        navigationItem.rightBarButtonItems = [
            UIBarButtonItem(systemItem: .done, primaryAction: UIAction { [weak self] _ in self?.setEditing(false, animated: true) }),
            actions,
        ]
    }

    private func swipeActions(for indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        guard !isEditing, let row = results.row(indexPath.item) else { return nil }
        let action = archived
            ? UIContextualAction(style: .normal, title: "Restore") { [weak self] _, _, done in
                self?.run("Could not restore the note", done) { try await AppCore.shared.restoreNote(key: row.noteKey) }
            }
            : UIContextualAction(style: .normal, title: row.suspended ? "Unsuspend" : "Suspend") { [weak self] _, _, done in
                self?.run("Could not change the card", done) { try await AppCore.shared.suspend(cards: [row.cardId], !row.suspended) }
            }
        action.backgroundColor = Palette.ink2
        return UISwipeActionsConfiguration(actions: [action])
    }

    override func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath],
                                 point: CGPoint) -> UIContextMenuConfiguration? {
        guard !isEditing, indexPaths.count == 1, let row = results.row(indexPaths[0].item) else { return nil }
        let archived = archived
        return UIContextMenuConfiguration(actionProvider: { [weak self] _ in
            UIMenu(children: CardActions.menu(row, archived: archived, from: self))
        })
    }

    private func run(_ failure: String, _ done: @escaping (Bool) -> Void, _ body: @escaping () async throws -> Void) {
        Task {
            do {
                try await body()
                AppCore.localChange()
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

/// The tabs, in the list's header.
private final class TabsHeader: UICollectionReusableView {
    static let id = "tabs"

    func show(_ tabs: TabsView) {
        guard tabs.superview !== self else { return }
        tabs.removeFromSuperview()
        tabs.translatesAutoresizingMaskIntoConstraints = false
        addSubview(tabs)
        NSLayoutConstraint.activate([
            tabs.topAnchor.constraint(equalTo: topAnchor),
            tabs.bottomAnchor.constraint(equalTo: bottomAnchor),
            tabs.leadingAnchor.constraint(equalTo: leadingAnchor),
            tabs.trailingAnchor.constraint(equalTo: trailingAnchor),
            tabs.heightAnchor.constraint(equalToConstant: 44),
        ])
    }
}

/// A card: its sort field, deck, variant, interval and tags, and a badge
/// with its state. The text follows the readable width, like the separator.
private final class CardRowCell: UICollectionViewListCell {
    static let id = "card"
    private let title = label(nil, .body, lines: 2)
    private let sub = label(nil, .meta)
    private let badge = Badge("")

    override init(frame: CGRect) {
        super.init(frame: frame)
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
        let readable = contentView.readableContentGuide
        NSLayoutConstraint.activate([
            row.topAnchor.constraint(equalTo: contentView.layoutMarginsGuide.topAnchor, constant: 4),
            row.bottomAnchor.constraint(equalTo: contentView.layoutMarginsGuide.bottomAnchor, constant: -4),
            row.leadingAnchor.constraint(equalTo: readable.leadingAnchor),
            row.trailingAnchor.constraint(equalTo: readable.trailingAnchor),
            separatorLayoutGuide.leadingAnchor.constraint(equalTo: row.leadingAnchor),
        ])
        accessories = [.multiselect(displayed: .whenEditing)]
    }

    required init?(coder: NSCoder) { fatalError() }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var background = UIBackgroundConfiguration.listCell()
        background.backgroundColor = state.isHighlighted || state.isSelected ? Palette.hover : Palette.bg
        backgroundConfiguration = background
    }

    func configure(_ row: CardRow, deck: String?, archived: Bool) {
        title.text = row.sortField.isEmpty ? row.noteKey : row.sortField
        var parts: [String] = []
        if let deck { parts.append(deck) }
        if !row.variant.isEmpty { parts.append(row.variant) }
        if row.phase == .review { parts.append("every \(Interval.format(TimeInterval(row.intervalDays) * 86_400))") }
        if !row.tags.isEmpty { parts.append(row.tags.joined(separator: " ")) }
        sub.text = parts.joined(separator: " · ")
        badge.isHidden = false
        if archived {
            badge.set("archived", tone: .suspended)
        } else if row.suspended {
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
