// The parts of the study screen around the card: the header with the
// session count, the queue counts and the session meter; the card's bar
// with its deck and queue; and what shows when nothing is due.

import InzaCardView
import UIKit

/// `.study__bar`: "12 / 40" and the queue counts on one line, the session
/// meter below.
final class StudyHeader: UIView {
    private let count = UILabel()
    private let counts = CountsView(large: true)
    private let meter = Meter()

    override init(frame: CGRect) {
        super.init(frame: frame)
        count.adjustsFontForContentSizeCategory = true
        count.isAccessibilityElement = true
        [count, counts, meter].forEach(addSubview)
    }

    required init?(coder: NSCoder) { fatalError() }

    /// `answered` of `answered + counts.total`; `current` frames the queue
    /// of the card on screen.
    func set(answered: Int, counts c: DueCounts, current: QueueKind?) {
        let total = answered + c.total
        let big = UIFontMetrics(forTextStyle: .title1).scaledFont(for: CardFonts.ui(28, weight: 600).monospacedDigits, maximumPointSize: 40)
        let small = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16).monospacedDigits, maximumPointSize: 24)
        let text = NSMutableAttributedString(string: answered.formatted(), attributes: [.font: big, .foregroundColor: Palette.ink])
        text.append(NSAttributedString(string: " / \(total.formatted())", attributes: [.font: small, .foregroundColor: Palette.ink3]))
        count.attributedText = text
        count.accessibilityLabel = "\(answered) of \(total) answered"
        counts.set(c, current: current.map(Self.queueIndex))
        meter.fraction = total == 0 ? 0 : CGFloat(answered) / CGFloat(total)
        setNeedsLayout()
    }

    /// The count column of a queue: New, Lrn, Due.
    private static func queueIndex(_ kind: QueueKind) -> Int {
        switch kind {
        case .new: 0
        case .learning, .interdayLearning: 1
        case .review: 2
        }
    }

    /// The count and the counts share a baseline row; the meter is 8 pt
    /// below it.
    private func line(width: CGFloat) -> CGFloat {
        max(ceil(count.sizeThatFits(CGSize(width: width, height: 100)).height), counts.sizeThatFits(.zero).height)
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        CGSize(width: size.width, height: line(width: size.width) + 8 + meter.height)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let width = bounds.width
        let countSize = count.sizeThatFits(CGSize(width: width, height: 100))
        let countsSize = counts.sizeThatFits(.zero)
        let row = line(width: width)
        count.frame = CGRect(x: 0, y: row - ceil(countSize.height),
                             width: min(width - countsSize.width - 8, ceil(countSize.width)), height: ceil(countSize.height))
        counts.frame = CGRect(x: width - countsSize.width, y: row - countsSize.height, width: countsSize.width, height: countsSize.height)
        meter.frame = CGRect(x: 0, y: row + 8, width: width, height: meter.height)
    }
}

/// `.card__bar`: the deck title and note ID on the leading side, the queue
/// badge on the trailing side.
final class CardBar: UIView {
    private let deck = label(nil, .legend)
    private let badge = Badge("")

    override init(frame: CGRect) {
        super.init(frame: frame)
        deck.numberOfLines = 1
        addSubview(deck)
        addSubview(badge)
    }

    required init?(coder: NSCoder) { fatalError() }

    /// `note`: the note key (`deck:note`); the bar shows its note ID.
    func set(deck title: String, note: String, kind: QueueKind) {
        deck.text = "\(title) · \(note.split(separator: ":", maxSplits: 1).last ?? "")"
        switch kind {
        case .new: badge.set("new", tone: .new)
        case .learning, .interdayLearning: badge.set("learning", tone: .learn)
        case .review: badge.set("review", tone: .review)
        }
        setNeedsLayout()
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        CGSize(width: size.width, height: max(badge.intrinsicContentSize.height, ceil(deck.font.lineHeight)))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = badge.intrinsicContentSize
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        badge.frame = CGRect(x: rtl ? 0 : bounds.width - b.width, y: (bounds.height - b.height) / 2, width: b.width, height: b.height)
        let w = max(0, bounds.width - b.width - 12)
        deck.frame = CGRect(x: rtl ? bounds.width - w : 0, y: 0, width: w, height: bounds.height)
    }
}

/// Nothing to study now: what the session did, when a learning card comes
/// back, Back to decks, and an undo button that names its change.
final class StudyDoneView: UIStackView {
    private let body = label(nil, .body)
    private let undo: InzaButton

    init(onBack: @escaping () -> Void, onUndo: @escaping () -> Void) {
        undo = InzaButton("Undo", kind: .ghost, action: onUndo)
        super.init(frame: .zero)
        axis = .vertical
        alignment = .center
        spacing = 12
        let heading = label("Done for now", .title)
        heading.textAlignment = .center
        body.textAlignment = .center
        let back = InzaButton("Back to decks", kind: .solid, size: .lg, action: onBack)
        back.widthAnchor.constraint(greaterThanOrEqualToConstant: 220).isActive = true
        [heading, body, back, undo].forEach(addArrangedSubview)
        setCustomSpacing(24, after: body)
    }

    required init(coder: NSCoder) { fatalError() }

    func set(answered n: Int, nextLearningAt: Date?, undoLabel: String?) {
        var lines: [String] = []
        if n > 0 { lines.append("You answered \(n) card\(n == 1 ? "" : "s") in this session.") }
        if let at = nextLearningAt {
            lines.append("A learning card comes back at \(at.formatted(date: .omitted, time: .shortened)).")
        } else {
            lines.append("Nothing else is due today.")
        }
        body.text = lines.joined(separator: " ")
        undo.isHidden = undoLabel == nil
        if let undoLabel { undo.setTitle(undoText(undoLabel)) }
    }
}

/// The undo button for a core undo label: "Answer" → "Undo answer".
func undoText(_ label: String) -> String {
    "Undo \(label.prefix(1).lowercased())\(label.dropFirst())"
}
