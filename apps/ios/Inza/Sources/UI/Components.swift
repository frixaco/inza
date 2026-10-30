// UIKit versions of the design-system components (design-system/
// components.css): buttons, the grade bar, queue counts, badges, panels,
// and type styles.

import InzaCardView
import UIKit

/// Type styles, scaled with Dynamic Type.
enum TextStyle {
    case legend, legendInk, meta, title, heading, body, small, num, display

    var font: UIFont {
        let (size, weight): (CGFloat, CGFloat) = switch self {
        case .legend: (13, 500)
        case .legendInk: (13, 600)
        case .meta: (13, 400)
        case .title: (28, 500)
        case .heading: (20, 600)
        case .body: (16, 400)
        case .small: (14, 400)
        case .num: (15, 400)
        case .display: (56, 500)
        }
        let base = self == .num ? CardFonts.mono(size) : CardFonts.ui(size, weight: weight)
        return UIFontMetrics(forTextStyle: .body).scaledFont(for: base)
    }

    var color: UIColor {
        switch self {
        case .legend, .meta, .small: Palette.ink3
        case .body, .num: Palette.ink2
        default: Palette.ink
        }
    }
}

@MainActor
func label(_ text: String?, _ style: TextStyle, lines: Int = 0) -> UILabel {
    let label = UILabel()
    label.text = text
    label.font = style.font
    label.textColor = style.color
    label.numberOfLines = lines
    label.adjustsFontForContentSizeCategory = true
    return label
}

// MARK: Button

/// `.btn`: default, solid (ink, the one primary per screen), ghost, danger.
final class InzaButton: UIButton {
    enum Kind { case normal, solid, ghost, danger }
    enum Size { case sm, md, lg, xl }

    let kind: Kind
    private var minimumHeight: CGFloat = 0

    init(_ title: String, kind: Kind = .normal, size: Size = .md, image: String? = nil, action: (() -> Void)? = nil) {
        self.kind = kind
        super.init(frame: .zero)
        let (height, fontSize, padding): (CGFloat, CGFloat, CGFloat) = switch size {
        case .sm: (36, 14, 12)
        case .md: (44, 15, 16)
        case .lg: (52, 16, 20)
        case .xl: (60, 17, 24)
        }
        var config = UIButton.Configuration.plain()
        config.attributedTitle = AttributedString(title, attributes: AttributeContainer([
            .font: UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(fontSize, weight: kind == .solid ? 600 : 500)),
        ]))
        if let image {
            config.image = UIImage(systemName: image, withConfiguration: UIImage.SymbolConfiguration(pointSize: fontSize - 1, weight: .semibold))
            config.imagePadding = 8
        }
        config.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: padding, bottom: 0, trailing: padding)
        config.background.cornerRadius = Metrics.radiusControl
        config.cornerStyle = .fixed
        configuration = config
        configurationUpdateHandler = { [unowned self] button in
            var c = button.configuration ?? config
            let down = button.isHighlighted
            let (face, edge, legend): (UIColor, UIColor, UIColor)
            if !button.isEnabled {
                (face, edge, legend) = (Palette.sunk, Palette.line, Palette.ink3)
            } else {
                switch self.kind {
                case .normal: (face, edge, legend) = (down ? Palette.sunk : Palette.surface, Palette.lineStrong, Palette.ink)
                case .solid:
                    let ink = down ? Palette.ink.withAlphaComponent(0.8) : Palette.ink
                    (face, edge, legend) = (ink, ink, Palette.bg)
                case .ghost: (face, edge, legend) = (down ? Palette.sunk : .clear, .clear, Palette.ink2)
                case .danger: (face, edge, legend) = (down ? Palette.sunk : Palette.surface, Palette.lineStrong, Palette.againInk)
                }
            }
            c.background.backgroundColor = face
            c.background.strokeColor = edge
            c.background.strokeWidth = 1
            c.baseForegroundColor = legend
            button.configuration = c
        }
        // The minimum height through the intrinsic size, not a constraint:
        // a configured button placed by frame (the study dock) with a
        // constraint of its own no longer centres its title after a resize
        // (it stayed top-left after a rotation).
        minimumHeight = height
        if let action { addAction(UIAction { _ in action() }, for: .primaryActionTriggered) }
    }

    required init?(coder: NSCoder) { fatalError() }

    override var intrinsicContentSize: CGSize {
        let size = super.intrinsicContentSize
        return CGSize(width: size.width, height: max(size.height, minimumHeight))
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let fit = super.sizeThatFits(size)
        return CGSize(width: fit.width, height: max(fit.height, minimumHeight))
    }

    func setTitle(_ title: String) {
        guard var c = configuration else { return }
        let font = c.attributedTitle?.runs.first?.attributes[AttributeScopes.UIKitAttributes.FontAttribute.self]
        c.attributedTitle = AttributedString(title, attributes: AttributeContainer([.font: font ?? CardFonts.ui(15, weight: 500)]))
        configuration = c
    }
}

// MARK: Grade bar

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

    func setEnabled(_ enabled: Bool) {
        buttons.forEach { $0.isEnabled = enabled }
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
    override var isEnabled: Bool { didSet { update() } }

    private func update() {
        let good = grade == 3
        let tone: UIColor = [Palette.againInk, Palette.hardInk, Palette.onGood, Palette.easyInk][grade - 1]
        let fill: UIColor = [Palette.again, Palette.hard, Palette.goodPress, Palette.easy][grade - 1]
        let fillEdge: UIColor = [Palette.againPress, Palette.hardPress, Palette.goodPress, Palette.easyPress][grade - 1]
        let on: UIColor = grade == 2 ? Palette.onHard : .white
        var face = good ? Palette.good : Palette.surface
        var edge = good ? Palette.good : Palette.lineStrong
        var titleColor = tone
        var sub = good ? Palette.onGood : Palette.ink2
        if isHighlighted {
            face = fill; edge = fillEdge; titleColor = on; sub = on
        }
        let t = traitCollection
        backgroundColor = face.resolvedColor(with: t)
        layer.borderColor = edge.resolvedColor(with: t).cgColor
        title.textColor = titleColor
        ivl.textColor = sub
        alpha = isEnabled ? 1 : 0.5
        layer.shadowColor = Palette.shadow.resolvedColor(with: t).cgColor
        layer.shadowOpacity = isHighlighted ? 0 : 1
        layer.shadowRadius = 1
        layer.shadowOffset = CGSize(width: 0, height: 1)
    }
}

// MARK: Counts and badges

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

extension UIFont {
    var monospacedDigits: UIFont {
        let d = fontDescriptor.addingAttributes([
            .featureSettings: [[UIFontDescriptor.FeatureKey.type: kNumberSpacingType,
                                UIFontDescriptor.FeatureKey.selector: kMonospacedNumbersSelector]],
        ])
        return UIFont(descriptor: d, size: pointSize)
    }
}

/// `.badge`: a pill. Queue badges carry a dot and a tint.
final class Badge: UILabel {
    enum Tone { case neutral, new, learn, review, warn, suspended }

    init(_ text: String, tone: Tone = .neutral) {
        super.init(frame: .zero)
        font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: CardFonts.ui(13, weight: 500))
        adjustsFontForContentSizeCategory = true
        layer.cornerRadius = 12
        clipsToBounds = true
        set(text, tone: tone)
        setContentHuggingPriority(.required, for: .horizontal)
        setContentCompressionResistancePriority(.required, for: .horizontal)
    }

    required init?(coder: NSCoder) { fatalError() }

    func set(_ text: String, tone: Tone) {
        let ink: UIColor = switch tone {
        case .neutral: Palette.ink2
        case .new: Palette.queueNew
        case .learn: Palette.queueLearn
        case .review: Palette.queueReview
        case .warn: Palette.hardInk
        case .suspended: Palette.ink3
        }
        let fill: UIColor = switch tone {
        case .neutral: Palette.sunk
        case .new: Palette.easy.withAlphaComponent(0.12)
        case .learn: Palette.again.withAlphaComponent(0.12)
        case .review: Palette.good.withAlphaComponent(0.12)
        case .warn: Palette.hard.withAlphaComponent(0.16)
        case .suspended: .clear
        }
        let s = NSMutableAttributedString()
        if [.new, .learn, .review, .warn].contains(tone) {
            s.append(NSAttributedString(string: "● ", attributes: [.font: CardFonts.ui(8), .foregroundColor: ink, .baselineOffset: 1.5]))
        }
        s.append(NSAttributedString(string: text, attributes: [.foregroundColor: ink]))
        attributedText = s
        backgroundColor = fill
        layer.borderWidth = tone == .suspended ? 1 : 0
        layer.borderColor = Palette.lineStrong.resolvedColor(with: traitCollection).cgColor
    }

    override var intrinsicContentSize: CGSize {
        let size = super.intrinsicContentSize
        return CGSize(width: size.width + 18, height: max(24, size.height + 6))
    }

    override func drawText(in rect: CGRect) {
        super.drawText(in: rect.insetBy(dx: 9, dy: 0))
    }
}

// MARK: Panels

/// A surface with a 1px line border and 10pt corners (`.deck-row`, form
/// groups), holding rows separated by 1px lines.
class Panel: UIView {
    let stack = UIStackView()

    init(rows: [UIView] = [], inset: UIEdgeInsets = UIEdgeInsets(top: 0, left: 16, bottom: 0, right: 16)) {
        super.init(frame: .zero)
        backgroundColor = Palette.surface
        layer.cornerRadius = Metrics.radiusControl
        layer.cornerCurve = .continuous
        layer.borderWidth = 1
        stack.axis = .vertical
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor, constant: inset.top),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -inset.bottom),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset.left),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -inset.right),
        ])
        rows.forEach(add)
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (p: Panel, _: UITraitCollection) in p.updateBorder() }
        updateBorder()
    }

    required init?(coder: NSCoder) { fatalError() }

    func add(_ row: UIView) {
        if !stack.arrangedSubviews.isEmpty {
            let line = UIView()
            line.backgroundColor = Palette.line
            line.heightAnchor.constraint(equalToConstant: 1).isActive = true
            stack.addArrangedSubview(line)
        }
        stack.addArrangedSubview(row)
    }

    private func updateBorder() {
        layer.borderColor = Palette.line.resolvedColor(with: traitCollection).cgColor
    }
}

/// A form row: name and hint on the leading side, a control on the trailing
/// side (`.setting`).
@MainActor
func settingRow(_ name: String, hint: String? = nil, control: UIView? = nil) -> UIView {
    let text = UIStackView(arrangedSubviews: [label(name, .heading)])
    (text.arrangedSubviews[0] as! UILabel).font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16, weight: 500))
    text.axis = .vertical
    text.spacing = 2
    if let hint { text.addArrangedSubview(label(hint, .small)) }
    let row = UIStackView(arrangedSubviews: [text])
    row.axis = .horizontal
    row.alignment = .center
    row.spacing = 16
    row.isLayoutMarginsRelativeArrangement = true
    row.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0)
    if let control {
        control.setContentHuggingPriority(.required, for: .horizontal)
        control.setContentCompressionResistancePriority(.required, for: .horizontal)
        row.addArrangedSubview(control)
    }
    row.heightAnchor.constraint(greaterThanOrEqualToConstant: 56).isActive = true
    return row
}

/// A section heading above a panel.
@MainActor
func sectionHeader(_ text: String) -> UILabel {
    let l = label(text, .legend)
    return l
}

/// A scrolling column of sections, centered at a readable width, on the
/// page ground. The base of the form screens.
class ScrollingFormViewController: UIViewController {
    let scroll = UIScrollView()
    let column = UIStackView()
    var maxWidth: CGFloat = 640

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.bg
        scroll.alwaysBounceVertical = true
        scroll.keyboardDismissMode = .interactive
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        column.axis = .vertical
        column.spacing = 8
        column.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(column)
        let g = scroll.contentLayoutGuide
        let wide = column.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -32)
        wide.priority = .required - 1
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.topAnchor),
            // Ends at the keyboard, so the last fields and Save scroll
            // into view above it.
            scroll.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            column.topAnchor.constraint(equalTo: g.topAnchor, constant: 16),
            column.bottomAnchor.constraint(equalTo: g.bottomAnchor, constant: -32),
            column.centerXAnchor.constraint(equalTo: scroll.frameLayoutGuide.centerXAnchor),
            column.widthAnchor.constraint(lessThanOrEqualToConstant: maxWidth),
            column.widthAnchor.constraint(lessThanOrEqualTo: scroll.frameLayoutGuide.widthAnchor, constant: -32),
            wide,
        ])
    }

    /// Adds a header and a panel with a gap above.
    @discardableResult
    func addSection(_ title: String?, _ rows: [UIView]) -> Panel {
        if column.arrangedSubviews.count > 0, let last = column.arrangedSubviews.last {
            column.setCustomSpacing(24, after: last)
        }
        if let title { column.addArrangedSubview(sectionHeader(title)) }
        let panel = Panel(rows: rows)
        column.addArrangedSubview(panel)
        return panel
    }

    func clear() {
        column.arrangedSubviews.forEach { $0.removeFromSuperview() }
    }
}

extension UIViewController {
    func showError(_ error: Error, title: String = "Something went wrong") {
        let alert = UIAlertController(title: title, message: describe(error), preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "OK", style: .default))
        present(alert, animated: true)
    }
}

// MARK: Versions

/// `.version`: one side of a conflict, in sync conflicts and the import
/// preview. Tap to choose it. The "new value" side holds a text view;
/// editing it chooses it.
final class VersionButton: UIControl, UITextViewDelegate {
    private let onPick: (String) -> Void
    private let editor: FieldTextView?

    init(title: String, value: JSONValue, selected: Bool = false, onPick: @escaping (String) -> Void) {
        self.onPick = onPick
        editor = nil
        super.init(frame: .zero)
        let text = label(value.isNull ? "—" : value.display, .body)
        text.textColor = Palette.ink
        build(title: title, content: text)
        isSelected = selected
        accessibilityLabel = "\(title): \(text.text ?? "")"
        isAccessibilityElement = true
        addAction(UIAction { [unowned self] _ in self.onPick("") }, for: .touchUpInside)
    }

    init(title: String, editing html: String, onPick: @escaping (String) -> Void) {
        self.onPick = onPick
        let editor = FieldTextView()
        editor.text = html
        editor.accessibilityLabel = title
        editor.textContainerInset = .zero
        editor.textContainer.lineFragmentPadding = 0
        self.editor = editor
        super.init(frame: .zero)
        editor.delegate = self
        build(title: title, content: editor)
        addAction(UIAction { [unowned self] _ in self.editor?.becomeFirstResponder() }, for: .touchUpInside)
    }

    required init?(coder: NSCoder) { fatalError() }

    private func build(title: String, content: UIView) {
        let stack = UIStackView(arrangedSubviews: [label(title, .legend), content])
        stack.axis = .vertical
        stack.spacing = 4
        stack.isUserInteractionEnabled = editor != nil
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 10),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -10),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
        ])
        layer.cornerRadius = Metrics.radiusRow
        layer.cornerCurve = .continuous
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (v: VersionButton, _: UITraitCollection) in v.updateLook() }
        updateLook()
    }

    override var isSelected: Bool { didSet { updateLook() } }
    override var isHighlighted: Bool { didSet { updateLook() } }

    override var accessibilityTraits: UIAccessibilityTraits {
        get { isSelected ? [.button, .selected] : .button }
        set {}
    }

    func textViewDidBeginEditing(_ textView: UITextView) { onPick(textView.text) }
    func textViewDidChange(_ textView: UITextView) { onPick(textView.text) }

    private func updateLook() {
        backgroundColor = isSelected ? Palette.surface : (isHighlighted ? Palette.hover : Palette.sunk)
        layer.borderWidth = isSelected ? 2 : 1
        layer.borderColor = (isSelected ? Palette.ink : Palette.line).resolvedColor(with: traitCollection).cgColor
    }
}

// MARK: Meter and notice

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

/// A short message that appears above the bottom of the screen and goes
/// away by itself (`.notice`: surface, 1pt line border, 10pt corners).
final class NoticeView: UIView {
    private let text = label(nil, .small)
    private var hideWork: DispatchWorkItem?

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = Palette.surface
        layer.cornerRadius = Metrics.radiusControl
        layer.cornerCurve = .continuous
        layer.borderWidth = 1
        layer.shadowOffset = CGSize(width: 0, height: 1)
        layer.shadowRadius = 2
        layer.shadowOpacity = 1
        text.textColor = Palette.ink
        text.textAlignment = .center
        addSubview(text)
        alpha = 0
        isUserInteractionEnabled = false
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (v: NoticeView, _: UITraitCollection) in v.updateColors() }
        updateColors()
    }

    required init?(coder: NSCoder) { fatalError() }

    private func updateColors() {
        layer.borderColor = Palette.line.resolvedColor(with: traitCollection).cgColor
        layer.shadowColor = Palette.shadow.resolvedColor(with: traitCollection).cgColor
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let fit = text.sizeThatFits(CGSize(width: size.width - 32, height: .greatestFiniteMagnitude))
        return CGSize(width: min(size.width, ceil(fit.width) + 32), height: ceil(fit.height) + 20)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        text.frame = bounds.insetBy(dx: 16, dy: 10)
    }

    func show(_ message: String) {
        text.text = message
        superview?.setNeedsLayout()
        UIAccessibility.post(notification: .announcement, argument: message)
        hideWork?.cancel()
        let reduce = UIAccessibility.isReduceMotionEnabled
        UIView.animate(withDuration: reduce ? 0 : 0.15) { self.alpha = 1 }
        let work = DispatchWorkItem { [weak self] in
            UIView.animate(withDuration: reduce ? 0 : 0.2) { self?.alpha = 0 }
        }
        hideWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 2.5, execute: work)
    }
}

// MARK: Form controls

/// `.numfield`: a number with a unit, right-aligned, in a 44pt field with a
/// 1pt strong border and the focus outline while editing.
final class NumberField: UIView, UITextFieldDelegate {
    private let field = UITextField()
    private let unit = label(nil, .small)
    let range: ClosedRange<Double>
    let decimals: Int
    var onChange: ((Double) -> Void)?

    init(value: Double, unit text: String? = nil, range: ClosedRange<Double>, decimals: Int = 0) {
        self.range = range
        self.decimals = decimals
        super.init(frame: .zero)
        backgroundColor = Palette.surface
        layer.cornerRadius = Metrics.radiusControl
        layer.cornerCurve = .continuous
        layer.borderWidth = 1
        field.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(17, weight: 500).monospacedDigits)
        field.adjustsFontForContentSizeCategory = true
        field.textColor = Palette.ink
        field.tintColor = Palette.focus
        field.textAlignment = .right
        field.keyboardType = decimals > 0 ? .decimalPad : .numberPad
        field.delegate = self
        field.text = format(value)
        field.addAction(UIAction { [weak self] _ in self?.changed() }, for: .editingChanged)
        unit.text = text
        let stack = UIStackView(arrangedSubviews: [field] + (text == nil ? [] : [unit]))
        stack.spacing = 6
        stack.alignment = .center
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            stack.centerYAnchor.constraint(equalTo: centerYAnchor),
            heightAnchor.constraint(greaterThanOrEqualToConstant: Metrics.heightMedium),
            field.widthAnchor.constraint(greaterThanOrEqualToConstant: 40),
        ])
        isAccessibilityElement = false
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (v: NumberField, _: UITraitCollection) in v.updateBorder() }
        updateBorder()
    }

    required init?(coder: NSCoder) { fatalError() }

    override var accessibilityLabel: String? {
        didSet { field.accessibilityLabel = accessibilityLabel }
    }

    var value: Double {
        get { Double(field.text?.replacingOccurrences(of: ",", with: ".") ?? "") ?? range.lowerBound }
        set { field.text = format(newValue) }
    }

    private func format(_ v: Double) -> String {
        decimals == 0 ? String(Int(v.rounded())) : String(format: "%.\(decimals)f", v)
    }

    private func changed() {
        guard let v = Double(field.text?.replacingOccurrences(of: ",", with: ".") ?? "") else { return }
        onChange?(min(range.upperBound, max(range.lowerBound, v)))
    }

    func textFieldDidBeginEditing(_ textField: UITextField) { updateBorder() }

    /// On leaving the field, clamp the value into its range and show it.
    func textFieldDidEndEditing(_ textField: UITextField) {
        let v = min(range.upperBound, max(range.lowerBound, value))
        value = v
        onChange?(v)
        updateBorder()
    }

    private func updateBorder() {
        let color = field.isEditing ? Palette.focus : Palette.lineStrong
        layer.borderColor = color.resolvedColor(with: traitCollection).cgColor
        layer.borderWidth = field.isEditing ? 2 : 1
    }
}

/// A one-line text input in the same frame as `NumberField`.
final class TextField: UITextField {
    init(text: String?, placeholder: String? = nil) {
        super.init(frame: .zero)
        self.text = text
        self.placeholder = placeholder
        font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16))
        adjustsFontForContentSizeCategory = true
        textColor = Palette.ink
        tintColor = Palette.focus
        backgroundColor = Palette.surface
        autocapitalizationType = .none
        autocorrectionType = .no
        layer.cornerRadius = Metrics.radiusControl
        layer.cornerCurve = .continuous
        heightAnchor.constraint(greaterThanOrEqualToConstant: Metrics.heightMedium).isActive = true
        addAction(UIAction { [weak self] _ in self?.updateBorder() }, for: .editingDidBegin)
        addAction(UIAction { [weak self] _ in self?.updateBorder() }, for: .editingDidEnd)
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (v: TextField, _: UITraitCollection) in v.updateBorder() }
        updateBorder()
    }

    required init?(coder: NSCoder) { fatalError() }

    private func updateBorder() {
        let color = isEditing ? Palette.focus : Palette.lineStrong
        layer.borderColor = color.resolvedColor(with: traitCollection).cgColor
        layer.borderWidth = isEditing ? 2 : 1
    }

    override func textRect(forBounds bounds: CGRect) -> CGRect { bounds.insetBy(dx: 12, dy: 0) }
    override func editingRect(forBounds bounds: CGRect) -> CGRect { bounds.insetBy(dx: 12, dy: 0) }
    override func placeholderRect(forBounds bounds: CGRect) -> CGRect { bounds.insetBy(dx: 12, dy: 0) }
}

/// A choice from a short list: a `.btn--sm` that opens a menu and shows the
/// chosen title.
final class SelectButton: UIButton {
    var onChange: ((String) -> Void)?

    /// A pick from a flat list; the button shows the chosen title.
    convenience init(options: [(value: String, title: String)], selected: String?) {
        self.init(style: ())
        changesSelectionAsPrimaryAction = true
        menu = UIMenu(children: options.map { option in
            UIAction(title: option.title, state: option.value == selected ? .on : .off) { [weak self] _ in
                self?.onChange?(option.value)
            }
        })
    }

    /// A pick on another screen (a long list): the button shows `title`
    /// and sends `.primaryActionTriggered`.
    convenience init(title: String) {
        self.init(style: ())
        configuration?.title = title
        showsMenuAsPrimaryAction = false
    }

    private init(style: Void) {
        super.init(frame: .zero)
        var config = UIButton.Configuration.plain()
        config.indicator = .popup
        config.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: 12, bottom: 0, trailing: 12)
        config.baseForegroundColor = Palette.ink
        config.background.backgroundColor = Palette.surface
        config.background.strokeColor = Palette.lineStrong
        config.background.strokeWidth = 1
        config.background.cornerRadius = Metrics.radiusControl
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attrs in
            var a = attrs
            a.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(15, weight: 500))
            return a
        }
        configuration = config
        showsMenuAsPrimaryAction = true
        heightAnchor.constraint(greaterThanOrEqualToConstant: Metrics.heightMedium).isActive = true
    }

    required init?(coder: NSCoder) { fatalError() }
}

/// A switch in ink when on (`.switch[aria-checked=true]`).
@MainActor
func inzaSwitch(_ on: Bool, label text: String, onChange: @escaping (Bool) -> Void) -> UISwitch {
    let s = UISwitch()
    s.onTintColor = Palette.ink
    s.isOn = on
    s.accessibilityLabel = text
    s.addAction(UIAction { [weak s] _ in if let s { onChange(s.isOn) } }, for: .valueChanged)
    return s
}

// MARK: Tabs

/// `.tabs`: underline tabs; the selected one is underlined in ink. A tab
/// can show a count (`.tab small`). They scroll sideways when they do not
/// fit.
final class TabsView: UIScrollView {
    private let titles: [String]
    private var counts: [Int?]
    private var buttons: [UIButton] = []
    private let underline = UIView()
    private let rule = UIView()
    private(set) var selected = 0
    var onSelect: ((Int) -> Void)?

    init(titles: [String]) {
        self.titles = titles
        counts = titles.map { _ in nil }
        super.init(frame: .zero)
        backgroundColor = Palette.bg
        showsHorizontalScrollIndicator = false
        alwaysBounceHorizontal = false
        rule.backgroundColor = Palette.line
        addSubview(rule)
        for i in titles.indices {
            let b = UIButton(type: .custom)
            b.addAction(UIAction { [weak self] _ in self?.select(i) }, for: .primaryActionTriggered)
            buttons.append(b)
            addSubview(b)
        }
        underline.backgroundColor = Palette.ink
        addSubview(underline)
        update()
    }

    required init?(coder: NSCoder) { fatalError() }

    func select(_ index: Int) {
        guard index != selected else { return }
        selected = index
        update()
        layoutIfNeeded()
        scrollRectToVisible(buttons[index].frame.insetBy(dx: -24, dy: 0), animated: true)
        onSelect?(index)
    }

    /// The count after each title; nil shows none.
    func setCounts(_ counts: [Int?]) {
        guard counts != self.counts else { return }
        self.counts = counts
        update()
    }

    private func update() {
        let font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(15, weight: 500), maximumPointSize: 20)
        let small = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(13, weight: 500).monospacedDigits, maximumPointSize: 18)
        for (i, b) in buttons.enumerated() {
            let color = i == selected ? Palette.ink : Palette.ink3
            let title = NSMutableAttributedString(string: titles[i], attributes: [.font: font, .foregroundColor: color])
            if let count = counts[i] {
                title.append(NSAttributedString(string: " \(count.formatted())", attributes: [.font: small, .foregroundColor: color]))
            }
            b.setAttributedTitle(title, for: .normal)
            b.accessibilityLabel = titles[i]
            b.accessibilityValue = counts[i].map { "\($0) cards" }
            b.accessibilityTraits = i == selected ? [.button, .selected] : .button
        }
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let inset = max(16, readableContentGuide.layoutFrame.minX)
        var x = inset - 7
        for b in buttons {
            let w = ceil(b.intrinsicContentSize.width) + 14
            b.frame = CGRect(x: x, y: 0, width: w, height: bounds.height - 1)
            x += w
        }
        contentSize = CGSize(width: x + inset - 7, height: bounds.height)
        rule.frame = CGRect(x: 0, y: bounds.height - 1, width: max(bounds.width, contentSize.width), height: 1)
        let s = buttons[selected].frame
        underline.frame = CGRect(x: s.minX, y: bounds.height - 2, width: s.width, height: 2)
    }
}
