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
        /// Answers today; nil until `withProgress` reads it.
        var done: Int?
        /// Cards in the deck (archived ones excluded); nil until read.
        var cards: Int?
    }

    private(set) var rows: [Row] = []
    private var all = DueCounts.zero
    private var openConflicts = 0
    private let empty = UIStackView()
    /// The account store (another one in tests).
    var core: AppCore = .shared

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
        refreshControl = UIRefreshControl()
        refreshControl?.addAction(UIAction { [weak self] _ in self?.pullToRefresh() }, for: .valueChanged)

        let add = UIBarButtonItem(systemItem: .add, menu: UIMenu(children: [
            UIAction(title: "Import deck package…", image: UIImage(systemName: "square.and.arrow.down")) { [weak self] _ in self?.pickPackage() },
            UIAction(title: "Add the sample deck", image: UIImage(systemName: "text.book.closed")) { [weak self] _ in self?.importSample() },
        ]))
        add.accessibilityLabel = "Import"
        let more = UIBarButtonItem(image: UIImage(systemName: "ellipsis"), menu: UIMenu(children: [
            UIAction(title: "Browse cards", image: UIImage(systemName: "rectangle.stack")) { [weak self] _ in
                self?.push(BrowseViewController(deckId: nil))
            },
            UIAction(title: "Stats", image: UIImage(systemName: "chart.bar")) { [weak self] _ in
                self?.push(StatsViewController(deckId: nil))
            },
            UIAction(title: "Sync issues", image: UIImage(systemName: "arrow.triangle.branch")) { [weak self] _ in
                self?.push(ConflictsViewController())
            },
            UIAction(title: "Archive", image: UIImage(systemName: "archivebox")) { [weak self] _ in
                self?.push(ArchiveViewController())
            },
        ]))
        more.accessibilityLabel = "More"
        let settings = UIBarButtonItem(image: UIImage(systemName: "gearshape"), primaryAction: UIAction { [weak self] _ in
            self?.push(SettingsViewController())
        })
        settings.accessibilityLabel = "Settings"
        navigationItem.rightBarButtonItems = [add, more]
        navigationItem.leftBarButtonItem = settings

        buildEmptyState()
        for name in [AppCore.didChange, SyncController.didFinish] {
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

    // MARK: Data

    /// The rows of the live decks, by title, with the counts of all decks
    /// from one `deck_counts` call. `done` and `cards` come from `known`
    /// (the rows on screen) until `withProgress` fills them in.
    static func rows(_ core: AppCore, known: [Row] = []) async throws -> [Row] {
        let decks = try await core.decks()
            .filter { $0.status == "live" }
            .sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
        let counts = decks.isEmpty ? [:] : try await core.deckCounts()
        let old = Dictionary(known.map { ($0.deck.id, $0) }, uniquingKeysWith: { a, _ in a })
        return decks.map { d in
            Row(deck: d, counts: counts[d.id] ?? .zero, done: old[d.id]?.done, cards: old[d.id]?.cards)
        }
    }

    /// `rows` with each deck's answers today and its size. One `stats`
    /// call per deck, and each reads every card of the account: about
    /// 0.5 s per deck with 20 000 cards, so this runs after the rows are
    /// on screen.
    static func withProgress(_ rows: [Row], _ core: AppCore) async throws -> [Row] {
        var out = rows
        for i in out.indices {
            let stats = try await core.stats(decks: [out[i].deck.id], days: 1)
            out[i].done = stats.reviewsToday
            out[i].cards = stats.totalCards
        }
        return out
    }

    /// True while a reload runs; `reloadAgain`: one more after it.
    private(set) var loading = false
    private var reloadAgain = false

    /// Reloads the rows: first the decks and counts, then their progress.
    /// The core runs one call at a time, so a reload asked for during one
    /// runs once after it, however often it was asked (a push, an
    /// answer); a long queue of reloads would hold up study.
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
                let rows = try await Self.rows(core, known: self.rows)
                let all = rows.isEmpty ? .zero : try await core.queue(decks: []).counts
                let conflicts = try await core.call("conflicts", ["open_only": true], as: [ConflictEntry].self)
                self.all = all
                openConflicts = conflicts.count
                show(rows)
                updateHeader()
                empty.isHidden = !rows.isEmpty
                guard !reloadAgain else { return }
                show(try await Self.withProgress(rows, core))
            } catch {
                showError(error, title: "Could not open the account")
            }
        }
    }

    private func show(_ rows: [Row]) {
        guard rows != self.rows else { return }
        let sameDecks = rows.map(\.deck.id) == self.rows.map(\.deck.id)
        self.rows = rows
        if sameDecks, let visible = tableView.indexPathsForVisibleRows {
            for path in visible {
                (tableView.cellForRow(at: path) as? DeckCell)?.configure(rows[path.row])
            }
            // The progress text can take more lines (accessibility sizes):
            // measure the rows again, or the counts get squeezed to nothing.
            UIView.performWithoutAnimation { tableView.performBatchUpdates(nil) }
        } else {
            tableView.reloadData()
        }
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
    private func updateHeader() {
        guard !rows.isEmpty else {
            tableView.tableHeaderView = nil
            return
        }
        let header = DeckListHeader(conflicts: openConflicts, due: all.total, decks: rows.count)
        header.onConflicts = { [weak self] in self?.push(ConflictsViewController()) }
        header.onStudyAll = { [weak self] in self?.open(nil) }
        let size = header.systemLayoutSizeFitting(CGSize(width: tableView.bounds.width, height: 0),
                                                  withHorizontalFittingPriority: .required,
                                                  verticalFittingPriority: .fittingSizeLevel)
        header.frame = CGRect(x: 0, y: 0, width: tableView.bounds.width, height: size.height)
        tableView.tableHeaderView = header
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if let header = tableView.tableHeaderView, header.frame.width != tableView.bounds.width { updateHeader() }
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
        prepare(url: url, scoped: true)
    }

    private func importSample() {
        guard let url = Bundle.main.resourceURL?.appendingPathComponent("SampleDeck/kaishi", isDirectory: true) else { return }
        prepare(url: url, scoped: false)
    }

    /// Reads and validates the whole package off the main thread, then
    /// shows the preview. Nothing is written until the learner applies it.
    func prepare(url: URL, scoped: Bool) {
        let accessing = scoped && url.startAccessingSecurityScopedResource()
        let path = url.path
        let loading = UIAlertController(title: "Reading the package…", message: url.lastPathComponent, preferredStyle: .alert)
        present(loading, animated: true)
        Task { [weak self] in
            defer { if accessing { url.stopAccessingSecurityScopedResource() } }
            do {
                let package = try await AppCore.shared.detached { try prepareImport(path: path) }
                loading.dismiss(animated: true) {
                    let preview = ImportPreviewViewController(package: package) { deckId in
                        self?.reload()
                        self?.openDeck(id: deckId)
                    }
                    let nav = UINavigationController(rootViewController: preview)
                    nav.modalPresentationStyle = .formSheet
                    self?.present(nav, animated: true)
                }
            } catch {
                loading.dismiss(animated: true) { self?.showError(error, title: "Could not import the package") }
            }
        }
    }

    private func openDeck(id: String) {
        Task {
            guard let deck = try? await AppCore.shared.decks().first(where: { $0.id == id }) else { return }
            open(deck)
        }
    }

    // MARK: Table

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int { rows.count }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: DeckCell.id, for: indexPath) as! DeckCell
        cell.configure(rows[indexPath.row])
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        open(rows[indexPath.row].deck)
    }

    /// Opens study for `deck`, or for every deck. On iPad the study screen
    /// fills the secondary column.
    private func open(_ deck: DeckInfo?) {
        push(StudyViewController(deck: deck))
    }

    override func tableView(_ tableView: UITableView, contextMenuConfigurationForRowAt indexPath: IndexPath, point: CGPoint) -> UIContextMenuConfiguration? {
        let deck = rows[indexPath.row].deck
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { [weak self] _ in
            UIMenu(children: [
                UIAction(title: "Study", image: UIImage(systemName: "play")) { _ in self?.open(deck) },
                UIAction(title: "Options", image: UIImage(systemName: "slider.horizontal.3")) { _ in
                    self?.push(DeckOptionsViewController(deck: deck))
                },
                UIAction(title: "Browse", image: UIImage(systemName: "rectangle.stack")) { _ in
                    self?.push(BrowseViewController(deckId: deck.id))
                },
                UIAction(title: "Stats", image: UIImage(systemName: "chart.bar")) { _ in
                    self?.push(StatsViewController(deckId: deck.id))
                },
                UIMenu(options: .displayInline, children: [
                    UIAction(title: "Archive deck", image: UIImage(systemName: "archivebox")) { _ in
                        self?.archive(deck)
                    },
                    UIAction(title: "Delete deck…", image: UIImage(systemName: "trash"), attributes: .destructive) { _ in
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

    /// Takes the deck out of study and counts; Archive restores it.
    private func archive(_ deck: DeckInfo) {
        Task {
            do {
                try await AppCore.shared.perform("archive_deck", ["id": deck.id])
                AppCore.localChange()
            } catch { showError(error) }
        }
    }

    private func confirmDelete(_ deck: DeckInfo) {
        let alert = UIAlertController(
            title: "Delete \(deck.title)?",
            message: "Its reviewed cards are archived with their history. Cards never answered are deleted.",
            preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Delete", style: .destructive) { [weak self] _ in
            Task {
                do {
                    try await AppCore.shared.perform("delete_deck", ["id": deck.id])
                    AppCore.localChange()
                } catch { self?.showError(error) }
            }
        })
        present(alert, animated: true)
    }
}

/// The deck list header: open sync issues, Study all, and the column legend.
private final class DeckListHeader: UIStackView {
    var onConflicts: (() -> Void)?
    var onStudyAll: (() -> Void)?

    init(conflicts: Int, due: Int, decks: Int) {
        super.init(frame: .zero)
        axis = .vertical
        spacing = 12
        isLayoutMarginsRelativeArrangement = true
        insetsLayoutMarginsFromSafeArea = false
        directionalLayoutMargins = NSDirectionalEdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0)
        if conflicts > 0 {
            let button = InzaButton("\(conflicts) sync issue\(conflicts == 1 ? "" : "s") to resolve", kind: .normal, size: .sm,
                                    image: "exclamationmark.triangle") { [weak self] in self?.onConflicts?() }
            button.tintColor = Palette.hardInk
            addArrangedSubview(row(button))
        }
        if decks > 1, due > 0 {
            addArrangedSubview(row(InzaButton("Study all · \(due.formatted())", kind: .solid) { [weak self] in self?.onStudyAll?() }))
        }
        // `.counts__row--head`, right-aligned over the counts.
        let legend = UIStackView(arrangedSubviews: ["New", "Lrn", "Due"].map { text in
            let l = label(text, .legend)
            l.textAlignment = .right
            // Over a count column: one line, as large as the counts may get.
            l.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(13, weight: 500), maximumPointSize: 20)
            l.numberOfLines = 1
            l.adjustsFontSizeToFitWidth = true
            l.minimumScaleFactor = 0.6
            l.widthAnchor.constraint(equalToConstant: 44).isActive = true
            return l
        })
        legend.spacing = 2
        legend.isAccessibilityElement = false
        legend.accessibilityElementsHidden = true
        let legendRow = UIStackView(arrangedSubviews: [UIView(), legend])
        legendRow.isLayoutMarginsRelativeArrangement = true
        legendRow.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: 0, bottom: 0, trailing: 16)
        addArrangedSubview(row(legendRow, fill: true))
    }

    required init(coder: NSCoder) { fatalError() }

    /// A row inset to the readable width, like the deck rows.
    private func row(_ content: UIView, fill: Bool = false) -> UIView {
        let wrap = UIView()
        content.translatesAutoresizingMaskIntoConstraints = false
        wrap.addSubview(content)
        let guide = wrap.readableContentGuide
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: wrap.topAnchor),
            content.bottomAnchor.constraint(equalTo: wrap.bottomAnchor),
            content.leadingAnchor.constraint(equalTo: guide.leadingAnchor),
            fill ? content.trailingAnchor.constraint(equalTo: guide.trailingAnchor)
                : content.trailingAnchor.constraint(lessThanOrEqualTo: guide.trailingAnchor),
        ])
        return wrap
    }
}

/// `.deck-row`: title, today's progress and card count, the three queue
/// counts, and a thin meter along the bottom for today's progress.
private final class DeckCell: UITableViewCell {
    static let id = "deck"
    private let box = UIView()
    private let title = label(nil, .heading)
    private let sub = label(nil, .meta)
    private let counts = CountsView()
    private let meter = Meter(rule: true)
    private let row = UIStackView()

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        selectionStyle = .none
        box.backgroundColor = Palette.surface
        box.layer.cornerRadius = Metrics.radiusControl
        box.layer.cornerCurve = .continuous
        box.layer.borderWidth = 1
        box.clipsToBounds = true
        title.font = UIFontMetrics(forTextStyle: .headline).scaledFont(for: CardFonts.ui(17, weight: 600))
        title.numberOfLines = 2
        let text = UIStackView(arrangedSubviews: [title, sub])
        text.axis = .vertical
        text.spacing = 2
        counts.setContentHuggingPriority(.required, for: .horizontal)
        counts.setContentCompressionResistancePriority(.required, for: .horizontal)
        // The counts stay at the trailing edge, under the legend, also when
        // they move below the title.
        let countsRow = UIStackView(arrangedSubviews: [UIView(), counts])
        countsRow.setContentHuggingPriority(.required, for: .horizontal)
        row.addArrangedSubview(text)
        row.addArrangedSubview(countsRow)
        row.spacing = 12
        for v in [row, box, meter] { v.translatesAutoresizingMaskIntoConstraints = false }
        box.addSubview(row)
        box.addSubview(meter)
        contentView.addSubview(box)
        NSLayoutConstraint.activate([
            box.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 4),
            box.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -4),
            box.leadingAnchor.constraint(equalTo: contentView.readableContentGuide.leadingAnchor),
            box.trailingAnchor.constraint(equalTo: contentView.readableContentGuide.trailingAnchor),
            row.topAnchor.constraint(equalTo: box.topAnchor, constant: 12),
            row.bottomAnchor.constraint(equalTo: meter.topAnchor, constant: -12),
            row.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: 16),
            row.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -16),
            meter.leadingAnchor.constraint(equalTo: box.leadingAnchor),
            meter.trailingAnchor.constraint(equalTo: box.trailingAnchor),
            meter.bottomAnchor.constraint(equalTo: box.bottomAnchor),
            meter.heightAnchor.constraint(equalToConstant: 3),
            box.heightAnchor.constraint(greaterThanOrEqualToConstant: 64),
        ])
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: DeckCell, _: UITraitCollection) in cell.updateBorder() }
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (cell: DeckCell, _: UITraitCollection) in cell.updateAxis() }
        updateBorder()
        updateAxis()
        isAccessibilityElement = true
        accessibilityTraits = .button
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Accessibility text sizes: the counts go on their own line below the
    /// title, and the title and progress wrap instead of being cut.
    private func updateAxis() {
        let large = traitCollection.preferredContentSizeCategory.isAccessibilityCategory
        row.axis = large ? .vertical : .horizontal
        row.alignment = large ? .fill : .center
        title.numberOfLines = large ? 0 : 2
        sub.numberOfLines = large ? 0 : 1
    }

    private func updateBorder() {
        box.layer.borderColor = Palette.line.resolvedColor(with: traitCollection).cgColor
    }

    override func setHighlighted(_ highlighted: Bool, animated: Bool) {
        super.setHighlighted(highlighted, animated: animated)
        box.backgroundColor = highlighted ? Palette.hover : Palette.surface
    }

    func configure(_ row: DeckListViewController.Row) {
        let c = row.counts
        title.text = row.deck.title
        let font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: CardFonts.ui(13, weight: 600).monospacedDigits, compatibleWith: traitCollection)
        let queues = "\(c.new) new, \(c.learning) learning, \(c.review) to review."
        counts.set(c)
        accessibilityLabel = row.deck.title
        guard let done = row.done, let cards = row.cards else {
            // Not read yet: a dash, not a wrong "0 cards".
            self.sub.attributedText = NSAttributedString(string: "–", attributes: [.font: font, .foregroundColor: Palette.ink3])
            meter.fraction = 0
            accessibilityValue = queues
            return
        }
        let today = done + c.total
        let sub = NSMutableAttributedString(string: "\(done.formatted()) / \(today.formatted())",
                                            attributes: [.font: font, .foregroundColor: Palette.ink2])
        sub.append(NSAttributedString(string: "   \(cards.formatted()) card\(cards == 1 ? "" : "s")",
                                      attributes: [.foregroundColor: Palette.ink3]))
        self.sub.attributedText = sub
        meter.fraction = today == 0 ? 0 : CGFloat(done) / CGFloat(today)
        accessibilityValue = "\(queues) \(done) of \(today) done today. \(cards) card\(cards == 1 ? "" : "s")."
    }
}
