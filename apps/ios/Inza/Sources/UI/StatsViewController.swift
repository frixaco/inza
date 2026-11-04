// Stats for one deck or every deck: today, cards by state, true retention
// over the last 30 days, and a 30-day forecast of due cards.

import InzaCardView
import UIKit

final class StatsViewController: ScrollingFormViewController {
    private let deckId: String?

    init(deckId: String?) {
        self.deckId = deckId
        super.init(nibName: nil, bundle: nil)
        title = "Stats"
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        Task {
            do {
                let stats = try await AppCore.shared.stats(decks: deckId.map { [$0] } ?? [], days: 30)
                var heading = "All decks"
                if let deckId, let deck = try await AppCore.shared.decks().first(where: { $0.id == deckId }) {
                    heading = deck.title
                }
                render(stats, heading: heading)
            } catch {
                showError(error, title: "Could not load the stats")
            }
        }
    }

    private func render(_ s: Stats, heading: String) {
        clear()
        column.addArrangedSubview(label(heading, .title))

        let minutes = Int((Double(s.timeTodayMs) / 60_000).rounded())
        let time = minutes < 60 ? "\(minutes) min" : String(format: "%.1f h", Double(minutes) / 60)
        addSection("Today", [grid([
            ("Reviews", s.reviewsToday.formatted(), nil),
            ("Time", time, nil),
            ("Due now", (s.due.learning + s.due.review).formatted(), nil),
            ("New left", s.due.new.formatted(), s.due.new > 0 ? Palette.queueNew : Palette.ink3),
        ])])

        addSection("Cards · \(s.totalCards.formatted()) in total", [grid([
            ("New", s.newCards.formatted(), s.newCards > 0 ? Palette.queueNew : Palette.ink3),
            ("Learning", s.learningCards.formatted(), s.learningCards > 0 ? Palette.queueLearn : Palette.ink3),
            ("Review", s.reviewCards.formatted(), s.reviewCards > 0 ? Palette.queueReview : Palette.ink3),
            ("Suspended", s.suspendedCards.formatted(), s.suspendedCards > 0 ? Palette.ink : Palette.ink3),
        ])])
        if s.archivedCards > 0 {
            column.addArrangedSubview(label("\(s.archivedCards.formatted()) archived cards keep their history and are not studied.", .small))
        }

        let r = s.retention
        func pct(_ x: Double?) -> String { x.map { String(format: "%.1f%%", $0 * 100) } ?? "—" }
        addSection("Retention · reviews of the last 30 days", [grid([
            ("All", pct(r.retention), r.retention == nil ? Palette.ink3 : Palette.goodInk),
            ("Young", pct(r.youngRetention), r.youngRetention == nil ? Palette.ink3 : nil),
            ("Mature", pct(r.matureRetention), r.matureRetention == nil ? Palette.ink3 : nil),
            ("Answered", r.answered.formatted(), nil),
        ])])

        let days = s.forecast.map { $0.learning + $0.review }
        let total = days.reduce(0, +)
        let busiest = days.max() ?? 0
        let box: UIStackView
        if total == 0 {
            box = UIStackView(arrangedSubviews: [label("Nothing is due in the next \(days.count) days.", .small)])
        } else {
            let chart = ForecastView(days: days)
            chart.isAccessibilityElement = true
            chart.accessibilityLabel = "Cards due per day for \(days.count) days, \(total) in total, at most \(busiest) in one day"
            let legend = UIStackView(arrangedSubviews: [label("Today", .meta), label("Busiest day \(busiest.formatted())", .meta),
                                                        label("\(days.count) days", .meta)])
            legend.distribution = .equalSpacing
            box = UIStackView(arrangedSubviews: [chart, legend])
        }
        box.axis = .vertical
        box.spacing = 8
        box.isLayoutMarginsRelativeArrangement = true
        box.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 16, leading: 0, bottom: 12, trailing: 0)
        addSection("Forecast · \(total.formatted()) due in \(days.count) days", [box])
    }

    /// `.stats`: four values in a row, each with its legend.
    private func grid(_ items: [(String, String, UIColor?)]) -> UIView {
        let row = UIStackView(arrangedSubviews: items.map { name, value, color in
            let v = UILabel()
            v.font = UIFontMetrics(forTextStyle: .title2).scaledFont(for: CardFonts.ui(22, weight: 600).monospacedDigits, maximumPointSize: 32)
            v.adjustsFontForContentSizeCategory = true
            v.adjustsFontSizeToFitWidth = true
            v.minimumScaleFactor = 0.7
            v.textColor = color ?? Palette.ink
            v.text = value
            let cell = UIStackView(arrangedSubviews: [label(name, .legend), v])
            cell.axis = .vertical
            cell.spacing = 2
            cell.isAccessibilityElement = true
            cell.accessibilityLabel = "\(name): \(value)"
            return cell
        })
        row.distribution = .fillEqually
        row.spacing = 16
        row.isLayoutMarginsRelativeArrangement = true
        row.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 16, leading: 0, bottom: 16, trailing: 0)
        return row
    }
}

/// `.forecast`: one bar per day in heat-3, today in ink.
private final class ForecastView: UIView {
    private let days: [Int]

    init(days: [Int]) {
        self.days = days
        super.init(frame: .zero)
        backgroundColor = .clear
        isOpaque = false
        contentMode = .redraw
        heightAnchor.constraint(equalToConstant: 120).isActive = true
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (v: ForecastView, _: UITraitCollection) in v.setNeedsDisplay() }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ rect: CGRect) {
        guard !days.isEmpty else { return }
        let gap: CGFloat = 3
        let w = (bounds.width - gap * CGFloat(days.count - 1)) / CGFloat(days.count)
        let top = CGFloat(max(1, days.max() ?? 1))
        for (i, n) in days.enumerated() {
            let h = max(1, bounds.height * CGFloat(n) / top)
            let x = CGFloat(i) * (w + gap)
            let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
            let bar = CGRect(x: rtl ? bounds.width - x - w : x, y: bounds.height - h, width: w, height: h)
            (i == 0 ? Palette.ink : Palette.heat3).setFill()
            UIBezierPath(roundedRect: bar, byRoundingCorners: [.topLeft, .topRight], cornerRadii: CGSize(width: 2, height: 2)).fill()
        }
    }
}
