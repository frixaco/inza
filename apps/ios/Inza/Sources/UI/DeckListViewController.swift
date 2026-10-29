// The deck list: one `.deck-row` per deck with its new, learning and due
// counts. Import a package or the sample deck from here; settings, browse,
// conflicts and the fixture gallery are in the bar.

import InzaCardView
import UIKit
import UniformTypeIdentifiers

final class DeckListViewController: UITableViewController, UIDocumentPickerDelegate {
    private struct Row: Hashable {
        var deck: DeckInfo
        var counts: DueCounts
    }

    private var rows: [Row] = []
    private let empty = UIStackView()
    private let syncBadge = Badge("", tone: .warn)
    private var openConflicts = 0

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
        tableView.contentInset.top = 8
        refreshControl = UIRefreshControl()
        refreshControl?.addAction(UIAction { [weak self] _ in self?.pullToRefresh() }, for: .valueChanged)

        let add = UIBarButtonItem(systemItem: .add, menu: UIMenu(children: [
            UIAction(title: "Import deck package…", image: UIImage(systemName: "square.and.arrow.down")) { [weak self] _ in self?.pickPackage() },
            UIAction(title: "Try a sample deck", image: UIImage(systemName: "sparkles")) { [weak self] _ in self?.importSample() },
        ]))
        add.accessibilityLabel = "Import"
        let more = UIBarButtonItem(image: UIImage(systemName: "ellipsis.circle"), menu: UIMenu(children: [
            UIAction(title: "Browse cards", image: UIImage(systemName: "rectangle.stack")) { [weak self] _ in
                self?.push(BrowseViewController(deckId: nil))
            },
            UIAction(title: "Conflicts", image: UIImage(systemName: "arrow.triangle.branch")) { [weak self] _ in
                self?.push(ConflictsViewController())
            },
            UIAction(title: "Card fixtures (debug)", image: UIImage(systemName: "hammer")) { [weak self] _ in
                self?.push(GalleryViewController(fixtures: (try? Fixture.loadAll()) ?? []))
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
        NotificationCenter.default.addObserver(forName: AppCore.didChange, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.reload() }
        }
        NotificationCenter.default.addObserver(forName: SyncController.didFinish, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.reload() }
        }
        reload()
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        reload()
    }

    private func push(_ controller: UIViewController) {
        navigationController?.pushViewController(controller, animated: true)
    }

    // MARK: Data

    func reload() {
        Task {
            do {
                let decks = try await AppCore.shared.decks().filter { $0.status == "live" }
                var rows: [Row] = []
                for deck in decks.sorted(by: { $0.title.localizedStandardCompare($1.title) == .orderedAscending }) {
                    let counts = (try? await AppCore.shared.queue(decks: [deck.id]).counts) ?? .zero
                    rows.append(Row(deck: deck, counts: counts))
                }
                let conflicts = (try? await AppCore.shared.call("conflicts", ["open_only": true], as: [ConflictEntry].self)) ?? []
                openConflicts = conflicts.count
                if rows != self.rows {
                    self.rows = rows
                    tableView.reloadData()
                }
                updateHeader()
                empty.isHidden = !rows.isEmpty
            } catch {
                showError(error, title: "Could not open the account")
            }
        }
    }

    private func pullToRefresh() {
        Task {
            if SyncSettings.isSignedIn { _ = try? await SyncController.shared.sync() }
            reload()
            refreshControl?.endRefreshing()
        }
    }

    private func updateHeader() {
        guard openConflicts > 0 else {
            tableView.tableHeaderView = nil
            return
        }
        let badge = Badge("\(openConflicts) conflict\(openConflicts == 1 ? "" : "s") to resolve", tone: .warn)
        let button = UIButton(primaryAction: UIAction { [weak self] _ in self?.push(ConflictsViewController()) })
        button.addSubview(badge)
        badge.translatesAutoresizingMaskIntoConstraints = false
        badge.isUserInteractionEnabled = false
        let header = UIView(frame: CGRect(x: 0, y: 0, width: tableView.bounds.width, height: 40))
        header.addSubview(button)
        button.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            badge.leadingAnchor.constraint(equalTo: button.leadingAnchor),
            badge.centerYAnchor.constraint(equalTo: button.centerYAnchor),
            button.leadingAnchor.constraint(equalTo: header.readableContentGuide.leadingAnchor),
            button.topAnchor.constraint(equalTo: header.topAnchor),
            button.bottomAnchor.constraint(equalTo: header.bottomAnchor),
            button.trailingAnchor.constraint(equalTo: badge.trailingAnchor),
        ])
        tableView.tableHeaderView = header
    }

    // MARK: Empty state

    private func buildEmptyState() {
        empty.axis = .vertical
        empty.alignment = .center
        empty.spacing = 12
        let heading = label("No decks yet", .title)
        let body = label("Import a deck package (a .zip file or a folder), or start with the example deck.", .body)
        body.textAlignment = .center
        let importButton = InzaButton("Import a deck", kind: .solid, size: .lg) { [weak self] in self?.pickPackage() }
        let sample = InzaButton("Try a sample deck", kind: .normal, size: .lg) { [weak self] in self?.importSample() }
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
        let loading = UIAlertController(title: "Reading package…", message: url.lastPathComponent, preferredStyle: .alert)
        present(loading, animated: true)
        Task {
            defer { if accessing { url.stopAccessingSecurityScopedResource() } }
            do {
                let package = try await AppCore.shared.detached { try prepareImport(path: path) }
                loading.dismiss(animated: true) {
                    let preview = ImportPreviewViewController(package: package) { deckId in
                        self.reload()
                        self.openDeck(id: deckId)
                    }
                    let nav = UINavigationController(rootViewController: preview)
                    nav.modalPresentationStyle = .formSheet
                    self.present(nav, animated: true)
                }
            } catch {
                loading.dismiss(animated: true) { self.showError(error, title: "Could not import the package") }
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
        let row = rows[indexPath.row]
        cell.configure(deck: row.deck, counts: row.counts)
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        open(rows[indexPath.row].deck)
    }

    private func open(_ deck: DeckInfo) {
        let study = StudyViewController(deck: deck)
        if let split = splitViewController, !split.isCollapsed {
            split.setViewController(UINavigationController(rootViewController: study), for: .secondary)
            split.show(.secondary)
        } else {
            push(study)
        }
    }

    override func tableView(_ tableView: UITableView, contextMenuConfigurationForRowAt indexPath: IndexPath, point: CGPoint) -> UIContextMenuConfiguration? {
        let deck = rows[indexPath.row].deck
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { [weak self] _ in
            UIMenu(children: [
                UIAction(title: "Study", image: UIImage(systemName: "play")) { _ in self?.open(deck) },
                UIAction(title: "Browse", image: UIImage(systemName: "rectangle.stack")) { _ in
                    self?.push(BrowseViewController(deckId: deck.id))
                },
                UIAction(title: "Export package", image: UIImage(systemName: "square.and.arrow.up")) { _ in
                    self?.export(deck, from: indexPath)
                },
                UIAction(title: "Delete deck", image: UIImage(systemName: "trash"), attributes: .destructive) { _ in
                    self?.confirmDelete(deck)
                },
            ])
        }
    }

    private func export(_ deck: DeckInfo, from indexPath: IndexPath) {
        Task {
            do {
                let data = try await AppCore.shared.run { try $0.exportZip(deckId: deck.id, includePersonal: false) }
                let name = deck.id.replacingOccurrences(of: "/", with: "-")
                let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(name).zip")
                try data.write(to: url)
                let share = UIActivityViewController(activityItems: [url], applicationActivities: nil)
                share.popoverPresentationController?.sourceView = tableView.cellForRow(at: indexPath) ?? view
                present(share, animated: true)
            } catch {
                showError(error, title: "Could not export the deck")
            }
        }
    }

    private func confirmDelete(_ deck: DeckInfo) {
        let alert = UIAlertController(title: "Delete \(deck.title)?", message: "Its notes go to the deck's archive; reviewed cards keep their history.", preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Delete", style: .destructive) { [weak self] _ in
            Task {
                do {
                    try await AppCore.shared.perform("delete_deck", ["id": deck.id])
                    self?.reload()
                } catch { self?.showError(error) }
            }
        })
        present(alert, animated: true)
    }
}

/// `.deck-row`: title, a sub line, and the three queue counts.
private final class DeckCell: UITableViewCell {
    static let id = "deck"
    private let box = UIView()
    private let title = label(nil, .heading)
    private let sub = label(nil, .meta)
    private let counts = CountsView()

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        selectionStyle = .none
        box.backgroundColor = Palette.surface
        box.layer.cornerRadius = 10
        box.layer.cornerCurve = .continuous
        box.layer.borderWidth = 1
        title.font = UIFontMetrics(forTextStyle: .headline).scaledFont(for: CardFonts.ui(17, weight: 600))
        title.numberOfLines = 2
        let text = UIStackView(arrangedSubviews: [title, sub])
        text.axis = .vertical
        text.spacing = 2
        let row = UIStackView(arrangedSubviews: [text, counts])
        row.alignment = .center
        row.spacing = 12
        row.translatesAutoresizingMaskIntoConstraints = false
        box.translatesAutoresizingMaskIntoConstraints = false
        box.addSubview(row)
        contentView.addSubview(box)
        NSLayoutConstraint.activate([
            box.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 4),
            box.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -4),
            box.leadingAnchor.constraint(equalTo: contentView.readableContentGuide.leadingAnchor),
            box.trailingAnchor.constraint(equalTo: contentView.readableContentGuide.trailingAnchor),
            row.topAnchor.constraint(equalTo: box.topAnchor, constant: 12),
            row.bottomAnchor.constraint(equalTo: box.bottomAnchor, constant: -12),
            row.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: 16),
            row.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -16),
            box.heightAnchor.constraint(greaterThanOrEqualToConstant: 64),
        ])
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: DeckCell, _: UITraitCollection) in cell.updateBorder() }
        updateBorder()
        accessibilityTraits = .button
    }

    required init?(coder: NSCoder) { fatalError() }

    private func updateBorder() {
        box.layer.borderColor = Palette.line.resolvedColor(with: traitCollection).cgColor
    }

    override func setHighlighted(_ highlighted: Bool, animated: Bool) {
        super.setHighlighted(highlighted, animated: animated)
        box.backgroundColor = highlighted ? Palette.hover : Palette.surface
    }

    func configure(deck: DeckInfo, counts c: DueCounts) {
        title.text = deck.title
        sub.text = c.total == 0 ? "Nothing due" : "\(c.total) to study"
        counts.set(c)
        isAccessibilityElement = true
        accessibilityLabel = "\(deck.title), \(c.new) new, \(c.learning) learning, \(c.review) due"
    }
}
