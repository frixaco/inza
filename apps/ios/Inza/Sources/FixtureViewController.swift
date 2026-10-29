// Debug: one fixture, each variant's front and back side by side (stacked
// on compact widths).

import InzaCardView
import UIKit

final class FixtureViewController: UIViewController {
    private let fixture: Fixture
    private let scroll = UIScrollView()
    private let descriptionLabel = UILabel()

    private struct Row {
        let header: UILabel
        let frontCaption: UILabel
        let backCaption: UILabel
        let front: CardView?
        let back: CardView?
    }

    private var rows: [Row] = []

    init(fixture: Fixture) {
        self.fixture = fixture
        super.init(nibName: nil, bundle: nil)
        title = fixture.name
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.bg
        scroll.alwaysBounceVertical = true
        scroll.keyboardDismissMode = .interactive
        view.addSubview(scroll)
        descriptionLabel.text = fixture.description
        descriptionLabel.numberOfLines = 0
        descriptionLabel.font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: CardFonts.ui(14))
        descriptionLabel.adjustsFontForContentSizeCategory = true
        descriptionLabel.textColor = Palette.ink3
        scroll.addSubview(descriptionLabel)

        for entry in fixture.variants {
            let header = legend(entry.variant.isEmpty ? "Card forward" : "Card \(entry.variant)", ink: true)
            let frontCaption = legend("Front")
            let backCaption = legend("Back")
            let key = "\(fixture.name)/\(entry.variant)"
            var config = CardConfiguration()
            config.math = CoreMathRenderer.shared
            let front = entry.front.map { card -> CardView in
                let view = CardView()
                view.configuration = config
                for (slot, text) in SampleTyped.answers[key] ?? [:] { view.typedInputs.set(text, slot: slot) }
                view.show(card)
                return view
            }
            let back = entry.back.map { CardView(card: $0, configuration: config) }
            // Typed answers: the front's inputs feed the back's comparison.
            if let front, let back {
                let typed = back.card?.typed ?? []
                let update = { [weak back, weak front] in
                    guard let back, let front else { return }
                    var comparisons: [UInt32: TypedComparison] = [:]
                    for slot in typed {
                        guard let expected = slot.expected, let text = front.typedInputs.values[slot.slot] else { continue }
                        comparisons[slot.slot] = CoreTyped.compare(typed: text, expected: expected)
                    }
                    back.configuration.typedComparisons = comparisons
                }
                front.typedInputs.onChange = { _, _ in update() }
                update()
            }
            for card in [front, back].compactMap({ $0 }) {
                card.onContentSizeChange = { [weak self] in self?.view.setNeedsLayout() }
                scroll.addSubview(card)
            }
            [header, frontCaption, backCaption].forEach(scroll.addSubview)
            rows.append(Row(header: header, frontCaption: frontCaption, backCaption: backCaption, front: front, back: back))
        }
    }

    private func legend(_ text: String, ink: Bool = false) -> UILabel {
        let label = UILabel()
        label.text = text
        label.font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: CardFonts.ui(13, weight: ink ? 600 : 500))
        label.adjustsFontForContentSizeCategory = true
        label.textColor = ink ? Palette.ink : Palette.ink3
        return label
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        scroll.frame = view.bounds
        let guide = view.safeAreaLayoutGuide.layoutFrame
        let margin: CGFloat = view.bounds.width >= 700 ? 24 : 16
        let x = guide.minX + margin
        let width = guide.width - margin * 2
        let wide = width >= 640
        let gap: CGFloat = 16
        var y: CGFloat = 12

        func place(_ label: UILabel, x: CGFloat, width: CGFloat) {
            let height = ceil(label.sizeThatFits(CGSize(width: width, height: 1000)).height)
            label.frame = CGRect(x: x, y: y, width: width, height: height)
        }

        place(descriptionLabel, x: x, width: width)
        y = descriptionLabel.frame.maxY + 20
        for row in rows {
            place(row.header, x: x, width: width)
            y = row.header.frame.maxY + 8
            if wide {
                let column = (width - gap) / 2
                place(row.frontCaption, x: x, width: column)
                place(row.backCaption, x: x + column + gap, width: column)
                y = row.frontCaption.frame.maxY + 6
                let frontHeight = row.front?.sizeThatFits(CGSize(width: column, height: 0)).height ?? 0
                let backHeight = row.back?.sizeThatFits(CGSize(width: column, height: 0)).height ?? 0
                let height = max(frontHeight, backHeight)
                row.front?.frame = CGRect(x: x, y: y, width: column, height: height)
                row.back?.frame = CGRect(x: x + column + gap, y: y, width: column, height: height)
                y += height + 32
            } else {
                for (caption, card) in [(row.frontCaption, row.front), (row.backCaption, row.back)] {
                    place(caption, x: x, width: width)
                    y = caption.frame.maxY + 6
                    let height = card?.sizeThatFits(CGSize(width: width, height: 0)).height ?? 0
                    card?.frame = CGRect(x: x, y: y, width: width, height: height)
                    y += height + 20
                }
                y += 12
            }
        }
        scroll.contentSize = CGSize(width: view.bounds.width, height: y + 24)
    }
}
