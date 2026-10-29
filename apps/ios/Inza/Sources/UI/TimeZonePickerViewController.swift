// The account's time zone (ABOUT: the day boundary and time zone are one
// setting per user): a searchable list, with this device's zone and UTC
// first. Each row shows the zone's UTC offset now.

import InzaCardView
import UIKit

final class TimeZonePickerViewController: UITableViewController, UISearchResultsUpdating {
    private let selected: String
    private let onPick: (String) -> Void
    private var sections: [(title: String?, zones: [String])] = []

    init(selected: String, onPick: @escaping (String) -> Void) {
        self.selected = selected
        self.onPick = onPick
        super.init(style: .insetGrouped)
        title = "Time zone"
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    /// The zones that match `query` (any part of the ID, with spaces for
    /// underscores), this device's zone and UTC first when there is no query.
    nonisolated static func sections(query: String, device: String = TimeZone.current.identifier,
                                     all: [String] = TimeZone.knownTimeZoneIdentifiers) -> [(title: String?, zones: [String])] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased().replacingOccurrences(of: " ", with: "_")
        let zones = Set(all + ["UTC"]).sorted()
        guard q.isEmpty else {
            return [(nil, zones.filter { $0.lowercased().contains(q) })]
        }
        return [("This device", [device]), (nil, ["UTC"]), ("All time zones", zones.filter { $0 != "UTC" })]
    }

    /// "UTC+5", "UTC−3:30", "UTC".
    nonisolated static func offset(_ id: String, at date: Date = Date()) -> String {
        guard let zone = TimeZone(identifier: id) else { return "" }
        let seconds = zone.secondsFromGMT(for: date)
        guard seconds != 0 else { return "UTC" }
        let h = abs(seconds) / 3600
        let m = abs(seconds) % 3600 / 60
        return "UTC\(seconds < 0 ? "−" : "+")\(h)\(m == 0 ? "" : String(format: ":%02d", m))"
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        tableView.backgroundColor = Palette.bg
        tableView.register(UITableViewCell.self, forCellReuseIdentifier: "zone")
        let search = UISearchController(searchResultsController: nil)
        search.searchResultsUpdater = self
        search.obscuresBackgroundDuringPresentation = false
        search.searchBar.placeholder = "Search time zones"
        navigationItem.searchController = search
        navigationItem.hidesSearchBarWhenScrolling = false
        sections = Self.sections(query: "")
    }

    func updateSearchResults(for searchController: UISearchController) {
        sections = Self.sections(query: searchController.searchBar.text ?? "")
        tableView.reloadData()
    }

    override func numberOfSections(in tableView: UITableView) -> Int { sections.count }

    override func tableView(_ tableView: UITableView, titleForHeaderInSection section: Int) -> String? { sections[section].title }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int { sections[section].zones.count }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let id = sections[indexPath.section].zones[indexPath.row]
        let cell = tableView.dequeueReusableCell(withIdentifier: "zone", for: indexPath)
        var content = UIListContentConfiguration.valueCell()
        content.text = id.replacingOccurrences(of: "_", with: " ")
        content.textProperties.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16))
        content.textProperties.color = Palette.ink
        content.secondaryText = Self.offset(id)
        content.secondaryTextProperties.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.mono(14))
        content.secondaryTextProperties.color = Palette.ink3
        cell.contentConfiguration = content
        cell.backgroundColor = Palette.surface
        cell.tintColor = Palette.ink
        cell.accessoryType = id == selected ? .checkmark : .none
        cell.accessibilityIdentifier = id
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        let id = sections[indexPath.section].zones[indexPath.row]
        onPick(id)
        // An active search is a presented controller; UIKit drops a pop
        // while it animates away, so it goes first, at once.
        guard let search = navigationItem.searchController, search.isActive else {
            navigationController?.popViewController(animated: true)
            return
        }
        search.dismiss(animated: false) { [weak self] in
            self?.navigationController?.popViewController(animated: true)
        }
    }
}
