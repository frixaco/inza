// The deck list: a `.deck-row` per deck with today's progress and its new,
// learning and due counts. Import (a package or the sample deck), Study
// all, browse, stats and conflicts start here; a deck's menu has its
// options, export and delete.

import InzaCardView
import UIKit
import UniformTypeIdentifiers

final class DeckListViewController: UITableViewController, UIDocumentPickerDelegate {
    struct Row: Hashable {
        var deck: DeckInfo
        var counts: DueCounts
        /// Answers today.
        var done: Int
        /// Cards in the deck (archived ones excluded).
        var cards: Int
    }

    /// The account store (another one in tests).
    var core: AppCore = .shared
    /// The rows on screen, in order.
    private(set) var rows: [Row] = []
    /// The rows by deck ID: the items of `dataSource`.
    private var rowsByID: [String: Row] = [:]
    private lazy var dataSource = UITableViewDiffableDataSource<Int, String>(tableView: tableView) { [weak self] table, path, id in
        let cell = table.dequeueReusableCell(withIdentifier: DeckCell.id, for: path) as! DeckCell
        if let row = self?.rowsByID[id] { cell.configure(row) }
        return cell
    }
    private let empty = UIStackView()

    init() {
        super.init(style: .plain)
        title = "Decks"
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        tableView.backgroundColor = Palette.bg
        tableView.separatorStyle = .none
        tableView.register(DeckCell.self, forCellReuseIdentifier: DeckCell.id)
        tableView.contentInset.bottom = 16
        var snapshot = NSDiffableDataSourceSnapshot<Int, String>()
        snapshot.appendSections([0])
        dataSource.applySnapshotUsingReloadData(snapshot)
        refreshControl = UIRefreshControl()
        refreshControl?.addAction(UIAction { [weak self] _ in self?.pullToRefresh() }, for: .valueChanged)

        let add = UIBarButtonItem(systemItem: .add, menu: UIMenu(children: [
            UIAction(title: "Import deck package…", image: UIImage(systemName: "square.and.arrow.down")) { [weak self] _ in self?.pickPackage() },
            UIAction(title: "Add the sample deck", image: UIImage(systemName: "text.book.closed")) { [weak self] _ in self?.importSample() },
        ]))
        add.accessibilityLabel = "Import"
        more.menu = moreMenu(issues: 0)
        more.accessibilityLabel = "More"
        let settings = UIBarButtonItem(image: UIImage(systemName: "gearshape"), primaryAction: UIAction { [weak self] _ in
            self?.push(SettingsViewController())
        })
        settings.accessibilityLabel = "Settings"
        navigationItem.rightBarButtonItems = [add, more]
        navigationItem.leftBarButtonItem = settings

        buildEmptyState()
        for name in [AppCore.didChange, SyncController.didFinish, DayWatch.didChange] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                // Only a list on screen reloads; the other one (the app has
                // a list for compact and one for expanded widths, and study
                // can cover it) reloads in `viewWillAppear`. Each reload
                // reads every card, and the core runs one call at a time.
                MainActor.assumeIsolated {
                    guard self?.viewIfLoaded?.window != nil else { return }
                    self?.reload()
                }
            }
        }
        reload()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        reload()
    }

    /// Shows a screen: in the detail column when the split view is
    /// expanded (iPad, wide windows), else pushed on this stack. The deck
    /// column stays a list.
    private func push(_ controller: UIViewController) {
        if let root = splitViewController as? RootViewController {
            root.showDetail(controller)
        } else {
            navigationController?.pushViewController(controller, animated: true)
        }
    }

    private let more = UIBarButtonItem(image: UIImage(systemName: "ellipsis"), menu: nil)

    /// Browse, Stats, Sync issues (with the open count) and Archive.
    private func moreMenu(issues: Int) -> UIMenu {
        let syncIssues = screen("Sync issues", "arrow.triangle.branch") { SyncIssuesViewController() }
        if issues > 0 { syncIssues.subtitle = "\(issues.formatted()) open" }
        return UIMenu(children: [
            screen("Browse cards", "rectangle.stack") { BrowseViewController(deckId: nil) },
            screen("Stats", "chart.bar") { StatsViewController(deckId: nil) },
            syncIssues,
            screen("Archive", "archivebox") { ArchiveViewController() },
        ])
    }

    /// A menu action that shows the screen `make` makes.
    private func screen(_ title: String, _ symbol: String, attributes: UIMenuElement.Attributes = [],
                        _ make: @escaping () -> UIViewController) -> UIAction {
        UIAction(title: title, image: UIImage(systemName: symbol), attributes: attributes) { [weak self] _ in self?.push(make()) }
    }

    // MARK: Data

    /// The rows of the live decks, by title, with their counts, answers
    /// today and sizes from one `deck_counts` call.
    nonisolated static func rows(_ core: AppCore) async throws -> [Row] {
        let decks = try await core.decks()
            .filter { $0.status == "live" }
            .sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
        let counts = decks.isEmpty ? [:] : try await core.deckCounts()
        return decks.map { d in
            let c = counts[d.id]
            return Row(deck: d, counts: c?.counts ?? .zero, done: c?.reviewsToday ?? 0, cards: c?.totalCards ?? 0)
        }
    }

    /// True while a reload runs; `reloadAgain`: one more after it.
    private(set) var loading = false
    private var reloadAgain = false

    /// Reloads the rows. The core runs one call at a time, so a reload
    /// asked for during one runs once after it, however often it was asked
    /// (a push, an answer); a long queue of reloads would hold up study.
    func reload() {
        guard !loading else {
            reloadAgain = true
            return
        }
        loading = true
        Task {
            defer {
                loading = false
                if reloadAgain {
                    reloadAgain = false
                    reload()
                }
            }
            do {
                let rows = try await Self.rows(core)
                let due = rows.isEmpty ? 0 : try await core.queue(decks: []).counts.total
                let issues = try await core.syncIssues()
                let open = issues.conflicts.count + issues.rejected.count
                show(rows)
                showHeader(issues: open, due: due)
                more.menu = moreMenu(issues: open)
                empty.isHidden = !rows.isEmpty
            } catch StoreError.damaged {
                offerStartOver()
            } catch {
                showError(error, title: "Could not open the account")
            }
        }
    }

    /// A damaged database fails every call and no retry fixes it. Start
    /// over moves it aside (it is kept) and opens an empty account.
    private func offerStartOver() {
        guard presentedViewController == nil else { return }
        let alert = UIAlertController(title: "Could not open the account", message: describe(StoreError.damaged), preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Not now", style: .cancel))
        alert.addAction(UIAlertAction(title: "Start over", style: .destructive) { [weak self] _ in
            Task {
                do {
                    try await self?.core.moveAside()
                    AppCore.localChange()
                    SyncController.shared.syncSoon(after: 0)
                } catch {
                    self?.showError(error, title: "Could not move the database aside")
                }
            }
        })
        present(alert, animated: true)
    }

    /// Puts `rows` on screen: new, gone and moved decks change rows, and a
    /// deck whose numbers changed has its row configured again (and
    /// measured again: the progress can take more lines at accessibility
    /// text sizes).
    private func show(_ rows: [Row]) {
        guard rows != self.rows else { return }
        let old = rowsByID
        self.rows = rows
        rowsByID = Dictionary(rows.map { ($0.deck.id, $0) }, uniquingKeysWith: { a, _ in a })
        var snapshot = dataSource.snapshot()
        snapshot.deleteItems(snapshot.itemIdentifiers)
        snapshot.appendItems(rows.map(\.deck.id))
        snapshot.reconfigureItems(rows.filter { row in old[row.deck.id].map { $0 != row } ?? false }.map(\.deck.id))
        UIView.performWithoutAnimation { dataSource.apply(snapshot, animatingDifferences: false) }
    }

    private func pullToRefresh() {
        Task {
            if SyncSettings.standard.isSignedIn { _ = try? await SyncController.shared.sync() }
            reload()
            refreshControl?.endRefreshing()
        }
    }

    /// Above the rows: a sync-issues notice, Study all, and the column
    /// legend (`.counts__row--head`).
    private func showHeader(issues: Int, due: Int) {
        guard !rows.isEmpty else {
            tableView.tableHeaderView = nil
            return
        }
        let header = DeckListHeader(issues: issues, due: due, decks: rows.count)
        header.onIssues = { [weak self] in self?.push(SyncIssuesViewController()) }
        header.onStudyAll = { [weak self] in self?.open(nil) }
        fit(header)
    }

    /// Sets `header` as the table's header, as wide as the table and as
    /// tall as it needs.
    private func fit(_ header: UIView) {
        let width = tableView.bounds.width
        let size = header.systemLayoutSizeFitting(CGSize(width: width, height: 0),
                                                  withHorizontalFittingPriority: .required,
                                                  verticalFittingPriority: .fittingSizeLevel)
        header.frame = CGRect(x: 0, y: 0, width: width, height: size.height)
        tableView.tableHeaderView = header
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if let header = tableView.tableHeaderView, header.frame.width != tableView.bounds.width { fit(header) }
    }

    // MARK: Empty state

    private func buildEmptyState() {
        empty.axis = .vertical
        empty.alignment = .center
        empty.spacing = 12
        let heading = label("No decks yet", .title)
        let body = label("Import a deck package, a .zip file or a folder. Or start with the sample deck.", .body)
        body.textAlignment = .center
        let importButton = InzaButton("Import a deck", kind: .solid, size: .lg) { [weak self] in self?.pickPackage() }
        let sample = InzaButton("Add the sample deck", kind: .normal, size: .lg) { [weak self] in self?.importSample() }
        empty.addArrangedSubview(heading)
        empty.addArrangedSubview(body)
        empty.setCustomSpacing(24, after: body)
        empty.addArrangedSubview(importButton)
        empty.addArrangedSubview(sample)
        empty.isHidden = true
        empty.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(empty)
        NSLayoutConstraint.activate([
            empty.centerXAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerXAnchor),
            empty.centerYAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerYAnchor, constant: -40),
            empty.widthAnchor.constraint(lessThanOrEqualTo: view.safeAreaLayoutGuide.widthAnchor, constant: -48),
            empty.widthAnchor.constraint(lessThanOrEqualToConstant: 420),
            importButton.widthAnchor.constraint(equalToConstant: 260),
            sample.widthAnchor.constraint(equalTo: importButton.widthAnchor),
        ])
    }

    // MARK: Import

    private func pickPackage() {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.zip, .folder], asCopy: false)
        picker.delegate = self
        picker.allowsMultipleSelection = false
        present(picker, animated: true)
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        guard let url = urls.first else { return }
        importPackage(at: url, scoped: true)
    }

    private func importSample() {
        guard let url = Bundle.main.resourceURL?.appendingPathComponent("SampleDeck/kaishi", isDirectory: true) else { return }
        importPackage(at: url, scoped: false)
    }

    /// The import preview of the package at `url`; after the import, its
    /// deck opens.
    func importPackage(at url: URL, scoped: Bool) {
        ImportPreviewViewController.present(packageAt: url, scoped: scoped, from: self) { [weak self] deckId in
            self?.reload()
            self?.openDeck(id: deckId)
        }
    }

    private func openDeck(id: String) {
        Task {
            guard let deck = try? await core.decks().first(where: { $0.id == id }) else { return }
            open(deck)
        }
    }

    // MARK: Table

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        open(rows[indexPath.row].deck)
    }

    /// Opens study for `deck`, or for every deck. On iPad the study screen
    /// fills the secondary column.
    private func open(_ deck: DeckInfo?) {
        push(StudyViewController(deck: deck, core: core))
    }

    override func tableView(_ tableView: UITableView, contextMenuConfigurationForRowAt indexPath: IndexPath, point: CGPoint) -> UIContextMenuConfiguration? {
        let deck = rows[indexPath.row].deck
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { [weak self] _ in
            guard let self else { return nil }
            return UIMenu(children: [
                UIAction(title: "Study", image: UIImage(systemName: "play")) { [weak self] _ in self?.open(deck) },
                screen("Options", "slider.horizontal.3") { DeckOptionsViewController(deck: deck) },
                screen("Browse", "rectangle.stack") { BrowseViewController(deckId: deck.id) },
                screen("Stats", "chart.bar") { StatsViewController(deckId: deck.id) },
                UIMenu(options: .displayInline, children: [
                    UIAction(title: "Archive deck", image: UIImage(systemName: "archivebox")) { [weak self] _ in
                        self?.change("Could not archive the deck") { try await $0.archiveDeck(deck.id) }
                    },
                    UIAction(title: "Delete deck…", image: UIImage(systemName: "trash"), attributes: .destructive) { [weak self] _ in
                        self?.confirmDelete(deck)
                    },
                ]),
            ])
        }
    }

    override func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath) -> UISwipeActionsConfiguration? {
        let deck = rows[indexPath.row].deck
        let options = UIContextualAction(style: .normal, title: "Options") { [weak self] _, _, done in
            self?.push(DeckOptionsViewController(deck: deck))
            done(true)
        }
        options.backgroundColor = Palette.ink2
        return UISwipeActionsConfiguration(actions: [options])
    }

    /// Runs a change of the account; it syncs, and the screens show it.
    private func change(_ failure: String, _ body: @escaping (AppCore) async throws -> Void) {
        Task {
            do {
                try await body(core)
                AppCore.localChange()
            } catch { showError(error, title: failure) }
        }
    }

    /// Archive keeps the deck out of study and counts until it is
    /// restored; delete archives its answered cards with their history and
    /// deletes the cards never answered.
    private func confirmDelete(_ deck: DeckInfo) {
        let alert = UIAlertController(
            title: "Delete \(deck.title)?",
            message: "Its reviewed cards are archived with their history. Cards never answered are deleted.",
            preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Delete", style: .destructive) { [weak self] _ in
            self?.change("Could not delete the deck") { try await $0.deleteDeck(deck.id) }
        })
        present(alert, animated: true)
    }
}
