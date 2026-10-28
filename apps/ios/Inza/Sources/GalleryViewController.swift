// Debug: every shared card fixture, as deck-row style rows.

import InzaCardView
import UIKit

final class GalleryViewController: UITableViewController {
    private let fixtures: [Fixture]

    init(fixtures: [Fixture]) {
        self.fixtures = fixtures
        super.init(style: .plain)
        title = "Card fixtures"
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        tableView.backgroundColor = Palette.bg
        tableView.separatorStyle = .none
        tableView.register(FixtureCell.self, forCellReuseIdentifier: FixtureCell.id)
        tableView.contentInset.top = 8
        if fixtures.isEmpty {
            let label = UILabel()
            label.text = "No fixtures in the bundle. Build with the “Copy card fixtures” phase."
            label.numberOfLines = 0
            label.textAlignment = .center
            label.font = CardFonts.ui(15)
            label.textColor = Palette.ink3
            tableView.backgroundView = label
        }
    }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int { fixtures.count }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: FixtureCell.id, for: indexPath) as! FixtureCell
        cell.configure(fixtures[indexPath.row])
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        navigationController?.pushViewController(FixtureViewController(fixture: fixtures[indexPath.row]), animated: true)
    }
}

/// `.deck-row`: surface, 1px line border, 10pt corners, title and sub line.
private final class FixtureCell: UITableViewCell {
    static let id = "fixture"
    private let box = UIView()
    private let title = UILabel()
    private let sub = UILabel()
    private let badge = PaddedLabel()

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        selectionStyle = .none
        box.backgroundColor = Palette.surface
        box.layer.cornerRadius = 10
        box.layer.cornerCurve = .continuous
        box.layer.borderWidth = 1
        title.font = UIFontMetrics(forTextStyle: .headline).scaledFont(for: CardFonts.ui(17, weight: 600))
        title.adjustsFontForContentSizeCategory = true
        title.textColor = Palette.ink
        sub.font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: CardFonts.ui(13))
        sub.adjustsFontForContentSizeCategory = true
        sub.textColor = Palette.ink3
        sub.numberOfLines = 2
        badge.font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: CardFonts.ui(13, weight: 500))
        badge.adjustsFontForContentSizeCategory = true
        badge.textColor = Palette.ink2
        badge.backgroundColor = Palette.sunk
        badge.layer.cornerRadius = 12
        badge.clipsToBounds = true
        badge.setContentCompressionResistancePriority(.required, for: .horizontal)
        badge.setContentHuggingPriority(.required, for: .horizontal)

        let text = UIStackView(arrangedSubviews: [title, sub])
        text.axis = .vertical
        text.spacing = 2
        let row = UIStackView(arrangedSubviews: [text, badge])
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
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: FixtureCell, _: UITraitCollection) in
            cell.updateBorder()
        }
        updateBorder()
    }

    required init?(coder: NSCoder) { fatalError() }

    private func updateBorder() {
        box.layer.borderColor = Palette.line.resolvedColor(with: traitCollection).cgColor
    }

    override func setHighlighted(_ highlighted: Bool, animated: Bool) {
        super.setHighlighted(highlighted, animated: animated)
        box.backgroundColor = highlighted ? Palette.hover : Palette.surface
    }

    func configure(_ fixture: Fixture) {
        title.text = fixture.name
        sub.text = fixture.description
        let count = fixture.sides.count
        badge.text = "\(count) side\(count == 1 ? "" : "s")"
        accessibilityLabel = "\(fixture.name), \(count) sides"
    }
}

/// `.badge`: a pill with 9pt side padding.
private final class PaddedLabel: UILabel {
    override var intrinsicContentSize: CGSize {
        let size = super.intrinsicContentSize
        return CGSize(width: size.width + 18, height: max(24, size.height + 6))
    }

    override func drawText(in rect: CGRect) {
        super.drawText(in: rect.insetBy(dx: 9, dy: 0))
    }
}
