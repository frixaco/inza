// Stats for one deck or every deck: the reviews of the last year with the
// streak (ReviewHeatmap, design system B.9), today, cards by state, true
// retention over the last 30 days, and a 30-day forecast of due cards.

import InzaCardView
import UIKit

final class StatsViewController: ScrollingFormViewController {
    private let deckId: String?
    /// The ReviewHeatmap, once the stats are on screen.
    private(set) var heatmap: ReviewHeatmapView?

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

        let r = s.retention
        func pct(_ x: Double?) -> String { x.map { String(format: "%.1f%%", $0 * 100) } ?? "—" }
        // One row: the panel draws a line between rows, the module none.
        let history = UIStackView(arrangedSubviews: [grid([
            ("Today", s.reviewsToday.formatted(), nil),
            ("Streak", "\(s.streakDays.formatted()) d", nil),
            ("Retention", pct(r.retention), r.retention == nil ? Palette.ink3 : Palette.goodInk),
            ("Reviews", s.totalReviews.formatted(), nil),
        ])])
        history.axis = .vertical
        if !s.reviewsPerDay.isEmpty {
            let map = ReviewHeatmapView(days: s.reviewsPerDay)
            heatmap = map
            history.addArrangedSubview(map.framed)
            history.addArrangedSubview(map.legend)
        }
        addSection("Reviews · one year", [history])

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

/// The ReviewHeatmap (design system B.9, `.heatmap`): one 16 pt cell per
/// day, a column per week, Monday at the top, oldest first. Today has the
/// orange ring and the rest of this week the future outline. It scrolls
/// sideways and opens scrolled to today.
final class ReviewHeatmapView: UIScrollView {
    static let cell: CGFloat = 16
    static let gap: CGFloat = 4
    /// Room for today's ring, which the scroll clips (`.heatmap` padding).
    static let pad: CGFloat = 4

    let days: [DayReviews]
    let weeks: Int
    private let grid: Grid
    private var openedAtToday = false

    init(days: [DayReviews]) {
        self.days = days
        let lead = days.first.map { Self.weekday($0.day) } ?? 0
        weeks = (lead + days.count + 6) / 7
        grid = Grid(levels: Self.levels(days.map(\.reviews)), lead: lead)
        super.init(frame: .zero)
        let step = Self.cell + Self.gap
        let size = CGSize(width: CGFloat(weeks) * step - Self.gap + 2 * Self.pad, height: 7 * step - Self.gap + 2 * Self.pad)
        grid.frame = CGRect(origin: .zero, size: size)
        addSubview(grid)
        contentSize = size
        heightAnchor.constraint(equalToConstant: size.height).isActive = true
        alwaysBounceHorizontal = false
        showsVerticalScrollIndicator = false
        isAccessibilityElement = true
        accessibilityLabel = "Reviews per day, last \(weeks) weeks"
        let today = days.last?.reviews ?? 0
        let busiest = days.map(\.reviews).max() ?? 0
        accessibilityValue = "Today \(today) reviews, at most \(busiest) in one day"
        accessibilityTraits = .image
    }

    required init?(coder: NSCoder) { fatalError() }

    /// The scroll with the ring's room outside the panel's text edge
    /// (`.heatmap` margin −4 pt), so the cells line up with the stats.
    lazy var framed: UIView = {
        let box = UIView()
        translatesAutoresizingMaskIntoConstraints = false
        box.addSubview(self)
        NSLayoutConstraint.activate([
            topAnchor.constraint(equalTo: box.topAnchor),
            bottomAnchor.constraint(equalTo: box.bottomAnchor),
            leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: -Self.pad),
            trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: Self.pad),
        ])
        return box
    }()

    /// `.heatmap__legend`: Less, the five levels, More, and the weeks.
    lazy var legend: UIView = {
        var scale: [UIView] = [label("Less", .meta)]
        for level in 0..<5 {
            let swatch = UIView()
            swatch.backgroundColor = Self.heat(level)
            swatch.layer.cornerRadius = 3
            swatch.widthAnchor.constraint(equalToConstant: 11).isActive = true
            swatch.heightAnchor.constraint(equalToConstant: 11).isActive = true
            scale.append(swatch)
        }
        scale.append(label("More", .meta))
        let less = UIStackView(arrangedSubviews: scale)
        less.alignment = .center
        less.spacing = 4
        less.setCustomSpacing(10, after: scale[0])
        less.setCustomSpacing(10, after: scale[5])
        less.isAccessibilityElement = false
        less.accessibilityElementsHidden = true
        let row = UIStackView(arrangedSubviews: [less, UIView(), label("\(weeks) weeks", .meta)])
        row.alignment = .center
        row.spacing = 12
        row.isLayoutMarginsRelativeArrangement = true
        row.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 16, trailing: 0)
        return row
    }()

    override func layoutSubviews() {
        super.layoutSubviews()
        // Opens at today: the end, or the start right to left.
        guard !openedAtToday, bounds.width > 0 else { return }
        openedAtToday = true
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        contentOffset.x = rtl ? 0 : max(0, contentSize.width - bounds.width)
    }

    /// The day of the week of a day number: 0 is Monday (1970-01-01 was a
    /// Thursday).
    static func weekday(_ day: Int) -> Int { ((day + 3) % 7 + 7) % 7 }

    /// The heat level (0–4) of each count, as on web: 0 without reviews,
    /// else the quartile of the learner's own days with reviews that the
    /// count reaches; the busiest days are 4.
    static func levels(_ counts: [Int]) -> [Int] {
        let busy = counts.filter { $0 > 0 }.sorted()
        return counts.map { n in
            guard n > 0 else { return 0 }
            // Days with at most n reviews.
            var lo = 0, hi = busy.count
            while lo < hi {
                let mid = (lo + hi) / 2
                if busy[mid] <= n { lo = mid + 1 } else { hi = mid }
            }
            return (4 * lo + busy.count - 1) / busy.count
        }
    }

    static func heat(_ level: Int) -> UIColor {
        [Palette.heat0, Palette.heat1, Palette.heat2, Palette.heat3, Palette.heat4][min(max(level, 0), 4)]
    }

    /// The cells, drawn in one view.
    private final class Grid: UIView {
        let levels: [Int]
        /// Empty slots before the first day, in its week.
        let lead: Int

        init(levels: [Int], lead: Int) {
            self.levels = levels
            self.lead = lead
            super.init(frame: .zero)
            backgroundColor = .clear
            isOpaque = false
            registerForTraitChanges([UITraitUserInterfaceStyle.self, UITraitLayoutDirection.self]) { (v: Grid, _: UITraitCollection) in
                v.setNeedsDisplay()
            }
        }

        required init?(coder: NSCoder) { fatalError() }

        override func draw(_ rect: CGRect) {
            let step = ReviewHeatmapView.cell + ReviewHeatmapView.gap
            let size = ReviewHeatmapView.cell, pad = ReviewHeatmapView.pad
            let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
            let slots = (lead + levels.count + 6) / 7 * 7
            for slot in lead..<slots {
                let x = pad + CGFloat(slot / 7) * step
                let box = CGRect(x: rtl ? bounds.width - x - size : x, y: pad + CGFloat(slot % 7) * step, width: size, height: size)
                guard box.insetBy(dx: -pad, dy: -pad).intersects(rect) else { continue }
                let day = slot - lead
                if day >= levels.count {
                    // This week after today (`.is-future`).
                    Palette.line.setStroke()
                    let path = UIBezierPath(roundedRect: box.insetBy(dx: 0.5, dy: 0.5), cornerRadius: 3.5)
                    path.lineWidth = 1
                    path.stroke()
                    continue
                }
                if day == levels.count - 1 {
                    // Today (`.is-today`): a 1.5 pt gap in the panel's
                    // color, then a 1.5 pt orange ring.
                    Palette.orange.setFill()
                    UIBezierPath(roundedRect: box.insetBy(dx: -3, dy: -3), cornerRadius: 7).fill()
                    Palette.surface.setFill()
                    UIBezierPath(roundedRect: box.insetBy(dx: -1.5, dy: -1.5), cornerRadius: 5.5).fill()
                }
                ReviewHeatmapView.heat(levels[day]).setFill()
                UIBezierPath(roundedRect: box, cornerRadius: 4).fill()
            }
        }
    }
}
