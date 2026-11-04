// What the app tells the learner: queue counts, progress meters,
// notices, the status line of a form, and error alerts.

import InzaCardView
import UIKit

/// `.counts__row`: new, learning, due in their queue inks; zero is ink-3.
/// The current queue gets a 2pt bar under its cell (`.is-current`).
final class CountsView: UIView {
    private let labels = (0..<3).map { _ in UILabel() }
    private let bar = UIView()
    private let large: Bool
    private var current: Int?

    init(large: Bool = false) {
        self.large = large
        super.init(frame: .zero)
        for l in labels {
            l.font = UIFontMetrics(forTextStyle: .body).scaledFont(
                for: CardFonts.ui(large ? 20 : 15, weight: 600).monospacedDigits, maximumPointSize: large ? 28 : 22)
            l.adjustsFontForContentSizeCategory = true
            l.textAlignment = .right
            addSubview(l)
        }
        bar.isHidden = true
        addSubview(bar)
        isAccessibilityElement = true
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Cell width and gap from `.counts__row` (52/8) and `.counts--lg` (64/6).
    private var cell: CGFloat { large ? 64 : 44 }
    private var gap: CGFloat { large ? 6 : 2 }
    private var inset: CGFloat { large ? 8 : 0 }

    private var lineHeight: CGFloat {
        ceil(max(labels[0].font.lineHeight, large ? 36 : 24))
    }

    override var intrinsicContentSize: CGSize {
        let widest = labels.map { ceil($0.intrinsicContentSize.width) + inset * 2 }.max() ?? 0
        let w = max(cell, widest)
        return CGSize(width: w * 3 + gap * 2, height: lineHeight)
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize { intrinsicContentSize }

    override func layoutSubviews() {
        super.layoutSubviews()
        let w = (bounds.width - gap * 2) / 3
        for (i, l) in labels.enumerated() {
            l.frame = CGRect(x: CGFloat(i) * (w + gap) + inset, y: 0, width: w - inset * 2, height: bounds.height)
        }
        if let current {
            bar.frame = CGRect(x: CGFloat(current) * (w + gap), y: bounds.height - 2, width: w, height: 2)
        }
    }

    /// `current`: 0 new, 1 learning, 2 review.
    func set(_ counts: DueCounts, current: Int? = nil) {
        let values = [counts.new, counts.learning, counts.review]
        let inks = [Palette.queueNew, Palette.queueLearn, Palette.queueReview]
        for (i, l) in labels.enumerated() {
            l.text = values[i].formatted()
            l.textColor = values[i] == 0 ? Palette.ink3 : inks[i]
        }
        self.current = current.flatMap { values[$0] == 0 ? nil : $0 }
        if let c = self.current { bar.backgroundColor = inks[c] }
        bar.isHidden = self.current == nil
        accessibilityLabel = "\(values[0]) new, \(values[1]) learning, \(values[2]) to review"
        invalidateIntrinsicContentSize()
        setNeedsLayout()
    }
}

/// `.meter`: a plain progress bar, 6pt, on the sunk track (`.meter--rule`:
/// 3pt, square ends, for a deck row).
final class Meter: UIView {
    private let fill = UIView()
    private let rule: Bool
    var fraction: CGFloat = 0 {
        didSet { setNeedsLayout() }
    }

    init(rule: Bool = false) {
        self.rule = rule
        super.init(frame: .zero)
        backgroundColor = Palette.sunk
        fill.backgroundColor = Palette.ink2
        addSubview(fill)
        clipsToBounds = true
        isAccessibilityElement = false
    }

    required init?(coder: NSCoder) { fatalError() }

    var height: CGFloat { rule ? 3 : 6 }

    override var intrinsicContentSize: CGSize { CGSize(width: UIView.noIntrinsicMetric, height: height) }

    override func layoutSubviews() {
        super.layoutSubviews()
        layer.cornerRadius = rule ? 0 : bounds.height / 2
        let w = bounds.width * min(1, max(0, fraction))
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        fill.frame = CGRect(x: rtl ? bounds.width - w : 0, y: 0, width: w, height: bounds.height)
    }
}

/// `.notice--warn`: what the last action did besides the obvious (a leech,
/// an undo), with Dismiss. It stays until the learner dismisses it or the
/// next action replaces it.
final class DismissibleNotice: UIView {
    private let text = label(nil, .small)
    var onDismiss: (() -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = Palette.surface
        layer.cornerRadius = Metrics.radiusControl
        layer.cornerCurve = .continuous
        layer.borderWidth = 1
        text.textColor = Palette.ink
        let dismiss = InzaButton("Dismiss", kind: .ghost, size: .sm) { [weak self] in self?.onDismiss?() }
        dismiss.setContentHuggingPriority(.required, for: .horizontal)
        dismiss.setContentCompressionResistancePriority(.required, for: .horizontal)
        let row = UIStackView(arrangedSubviews: [text, dismiss])
        row.spacing = 12
        row.alignment = .center
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        NSLayoutConstraint.activate([
            row.topAnchor.constraint(equalTo: topAnchor, constant: 6),
            row.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -6),
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 16),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -8),
        ])
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (v: DismissibleNotice, _: UITraitCollection) in v.updateBorder() }
        updateBorder()
    }

    required init?(coder: NSCoder) { fatalError() }

    var message: String? { text.text }

    /// The border: `--hard` mixed half with `--line`.
    private func updateBorder() {
        let hard = Palette.hard.resolvedColor(with: traitCollection)
        let line = Palette.line.resolvedColor(with: traitCollection)
        var (r1, g1, b1, r2, g2, b2): (CGFloat, CGFloat, CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0, 0, 0, 0, 0)
        hard.getRed(&r1, green: &g1, blue: &b1, alpha: nil)
        line.getRed(&r2, green: &g2, blue: &b2, alpha: nil)
        layer.borderColor = UIColor(red: (r1 + r2) / 2, green: (g1 + g2) / 2, blue: (b1 + b2) / 2, alpha: 1).cgColor
    }

    func show(_ message: String) {
        text.text = message
        UIAccessibility.post(notification: .announcement, argument: message)
    }
}

/// A line under a form action that says how it went: progress in ink-3,
/// success in good ink, failure in again ink (`.progress__error`).
final class StatusLabel: UILabel {
    enum Tone { case progress, success, failure }

    init() {
        super.init(frame: .zero)
        font = TextStyle.small.font
        adjustsFontForContentSizeCategory = true
        numberOfLines = 0
    }

    required init?(coder: NSCoder) { fatalError() }

    func show(_ message: String?, _ tone: Tone = .progress) {
        text = message
        textColor = switch tone {
        case .progress: Palette.ink3
        case .success: Palette.goodInk
        case .failure: Palette.againInk
        }
    }

    func show(_ error: Error) {
        show(describe(error), .failure)
    }
}

extension UIViewController {
    /// An alert for an action or a load that failed. `title` says what
    /// failed ("Could not …"); the message is the core's explanation.
    func showError(_ error: Error, title: String) {
        let alert = UIAlertController(title: title, message: describe(error), preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "OK", style: .default))
        present(alert, animated: true)
    }
}
