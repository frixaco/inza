// The views of the deck list: its header (sync issues, Study all, the
// column legend) and the `.deck-row` cell.

import InzaCardView
import UIKit

/// The deck list header: open sync issues, Study all, and the column legend.
final class DeckListHeader: UIStackView {
    var onIssues: (() -> Void)?
    var onStudyAll: (() -> Void)?

    /// `issues`: open conflicts and rejected changes (SYNC §8.5).
    init(issues: Int, due: Int, decks: Int) {
        super.init(frame: .zero)
        axis = .vertical
        spacing = 12
        isLayoutMarginsRelativeArrangement = true
        insetsLayoutMarginsFromSafeArea = false
        directionalLayoutMargins = NSDirectionalEdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0)
        if issues > 0 {
            // As on web: Sync issues with the open count in a warn badge.
            let button = InzaButton("Sync issues", kind: .normal, size: .sm) { [weak self] in self?.onIssues?() }
            button.accessibilityValue = "\(issues) open"
            let count = Badge(issues.formatted(), tone: .warn, dot: false)
            count.isAccessibilityElement = false
            let line = UIStackView(arrangedSubviews: [button, count])
            line.spacing = 8
            line.alignment = .center
            addArrangedSubview(row(line))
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
final class DeckCell: BoxCell {
    static let id = "deck"
    private let title = label(nil, .heading)
    private let sub = label(nil, .meta)
    private let counts = CountsView()
    private let meter = Meter(rule: true)
    private let row = UIStackView()

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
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
        for v in [row, meter] { v.translatesAutoresizingMaskIntoConstraints = false }
        box.addSubview(row)
        box.addSubview(meter)
        NSLayoutConstraint.activate([
            row.topAnchor.constraint(equalTo: box.topAnchor, constant: 12),
            row.bottomAnchor.constraint(equalTo: meter.topAnchor, constant: -12),
            row.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: 16),
            row.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -16),
            meter.leadingAnchor.constraint(equalTo: box.leadingAnchor),
            meter.trailingAnchor.constraint(equalTo: box.trailingAnchor),
            meter.bottomAnchor.constraint(equalTo: box.bottomAnchor),
            meter.heightAnchor.constraint(equalToConstant: 3),
        ])
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (cell: DeckCell, _: UITraitCollection) in cell.updateAxis() }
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

    func configure(_ row: DeckListViewController.Row) {
        let c = row.counts
        title.text = row.deck.title
        let font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: CardFonts.ui(13, weight: 600).monospacedDigits, compatibleWith: traitCollection)
        let queues = "\(c.new) new, \(c.learning) learning, \(c.review) to review."
        counts.set(c)
        accessibilityLabel = row.deck.title
        let done = row.done, cards = row.cards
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
