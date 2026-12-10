// The grade bar (`.grades`, design system B.3).

import InzaCardView
import UIKit

/// `.grades`: Again, Hard, Good, Easy as whole buttons; Good is solid and
/// wider. Each shows the next interval. The pressed one fills with its grade.
final class GradeBar: UIView {
    var onGrade: ((Int) -> Void)?
    private var buttons: [GradeButton] = []

    override init(frame: CGRect) {
        super.init(frame: frame)
        let stack = UIStackView()
        stack.axis = .horizontal
        stack.spacing = 8
        stack.distribution = .fill
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        for grade in 1...4 {
            let button = GradeButton(grade: grade)
            button.addAction(UIAction { [weak self] _ in self?.onGrade?(grade) }, for: .primaryActionTriggered)
            buttons.append(button)
            stack.addArrangedSubview(button)
        }
        // Good is 1.4 times as wide as the others.
        for b in [buttons[0], buttons[1], buttons[3]] {
            b.widthAnchor.constraint(equalTo: buttons[2].widthAnchor, multiplier: 1 / 1.4).isActive = true
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    func setIntervals(_ labels: [String]) {
        for (button, text) in zip(buttons, labels) { button.interval = text }
    }

    /// The grade being saved shows pressed in its colour until the next
    /// card shows (`.is-pressed`); nil takes grades again.
    func setPressed(_ grade: Int?) {
        for b in buttons {
            b.isPressed = b.grade == grade
            b.isEnabled = grade == nil
        }
    }
}

final class GradeButton: UIButton {
    let grade: Int
    private let title = UILabel()
    private let ivl = UILabel()
    var interval: String = "" {
        didSet {
            ivl.text = interval.isEmpty ? " " : interval
            accessibilityValue = interval
        }
    }

    static let names = ["Again", "Hard", "Good", "Easy"]

    init(grade: Int) {
        self.grade = grade
        super.init(frame: .zero)
        layer.cornerRadius = Metrics.radiusControl
        layer.cornerCurve = .continuous
        layer.borderWidth = 1
        title.text = Self.names[grade - 1]
        title.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16, weight: 600), maximumPointSize: 22)
        title.adjustsFontForContentSizeCategory = true
        ivl.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.mono(12), maximumPointSize: 16)
        ivl.adjustsFontForContentSizeCategory = true
        ivl.text = " "
        let stack = UIStackView(arrangedSubviews: [title, ivl])
        stack.axis = .vertical
        stack.alignment = .center
        stack.spacing = 2
        stack.isUserInteractionEnabled = false
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: centerYAnchor),
            stack.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: 4),
            heightAnchor.constraint(greaterThanOrEqualToConstant: 56),
            heightAnchor.constraint(greaterThanOrEqualTo: stack.heightAnchor, constant: 12),
        ])
        isAccessibilityElement = true
        accessibilityLabel = Self.names[grade - 1]
        accessibilityTraits = .button
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (b: GradeButton, _: UITraitCollection) in b.update() }
        update()
    }

    required init?(coder: NSCoder) { fatalError() }

    override var isHighlighted: Bool { didSet { update() } }
    var isPressed = false { didSet { update() } }

    private func update() {
        let good = grade == 3
        let tone: UIColor = [Palette.againInk, Palette.hardInk, UIColor.white, Palette.easyInk][grade - 1]
        let fill: UIColor = [Palette.again, Palette.hard, Palette.goodPress, Palette.easy][grade - 1]
        let fillEdge: UIColor = [Palette.againPress, Palette.hardPress, Palette.goodPress, Palette.easyPress][grade - 1]
        let on: UIColor = grade == 2 ? Palette.onHard : .white
        var face = good ? Palette.good : Palette.surface
        var edge = good ? Palette.good : Palette.lineStrong
        var titleColor = tone
        var sub = good ? UIColor.white : Palette.ink2
        let down = isHighlighted || isPressed
        if down {
            face = fill; edge = fillEdge; titleColor = on; sub = on
        }
        let t = traitCollection
        backgroundColor = face.resolvedColor(with: t)
        layer.borderColor = edge.resolvedColor(with: t).cgColor
        title.textColor = titleColor
        ivl.textColor = sub
        layer.shadowColor = Palette.shadow.resolvedColor(with: t).cgColor
        layer.shadowOpacity = down ? 0 : 1
        layer.shadowRadius = 1
        layer.shadowOffset = CGSize(width: 0, height: 1)
    }
}
