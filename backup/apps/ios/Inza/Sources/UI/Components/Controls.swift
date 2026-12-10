// UIKit versions of the design-system controls (design-system/
// components.css): buttons, the select and switch, number and text fields,
// underline tabs, and a conflict version to choose.

import InzaCardView
import UIKit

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

/// `.numfield`: a number with a unit, right-aligned, in a 44pt field with a
/// 1pt strong border and the focus outline while editing.
final class NumberField: UIView, UITextFieldDelegate {
    private let field = UITextField()
    private let unit = label(nil, .small)
    let range: ClosedRange<Double>
    /// Optional: an empty field means no value ("None").
    let optional: Bool
    /// On every change, with the value clamped into its range.
    var onChange: ((Double) -> Void)?
    /// When editing ends, with the clamped value; nil for an empty
    /// optional field.
    var onCommit: ((Double?) -> Void)?

    init(value: Double?, unit text: String? = nil, range: ClosedRange<Double>, optional: Bool = false) {
        self.range = range
        self.optional = optional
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
        field.keyboardType = .numberPad
        field.delegate = self
        field.text = value.map(format)
        if optional { field.placeholder = "None" }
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
        get { Double(field.text ?? "") ?? range.lowerBound }
        set { field.text = format(newValue) }
    }

    private func format(_ v: Double) -> String {
        String(Int(v.rounded()))
    }

    private func changed() {
        guard let v = Double(field.text ?? "") else { return }
        onChange?(min(range.upperBound, max(range.lowerBound, v)))
    }

    func textFieldDidBeginEditing(_ textField: UITextField) { updateBorder() }

    /// On leaving the field, clamp the value into its range and show it.
    func textFieldDidEndEditing(_ textField: UITextField) {
        updateBorder()
        if optional, (field.text ?? "").trimmingCharacters(in: .whitespaces).isEmpty {
            field.text = nil
            onCommit?(nil)
            return
        }
        let v = min(range.upperBound, max(range.lowerBound, value))
        value = v
        onChange?(v)
        onCommit?(v)
    }

    private func updateBorder() {
        let color = field.isEditing ? Palette.focus : Palette.lineStrong
        layer.borderColor = color.resolvedColor(with: traitCollection).cgColor
        layer.borderWidth = field.isEditing ? 2 : 1
    }
}

/// A one-line text input. Bordered, it has the frame of `NumberField`;
/// plain, it is a row of a panel, which draws the frame.
final class TextField: UITextField {
    private let bordered: Bool

    init(text: String?, placeholder: String? = nil, bordered: Bool = true) {
        self.bordered = bordered
        super.init(frame: .zero)
        self.text = text
        self.placeholder = placeholder
        font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16))
        adjustsFontForContentSizeCategory = true
        textColor = Palette.ink
        tintColor = Palette.focus
        backgroundColor = bordered ? Palette.surface : .clear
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
        guard bordered else { return }
        let color = isEditing ? Palette.focus : Palette.lineStrong
        layer.borderColor = color.resolvedColor(with: traitCollection).cgColor
        layer.borderWidth = isEditing ? 2 : 1
    }

    private var inset: CGFloat { bordered ? 12 : 0 }
    override func textRect(forBounds bounds: CGRect) -> CGRect { super.textRect(forBounds: bounds.insetBy(dx: inset, dy: 0)) }
    override func editingRect(forBounds bounds: CGRect) -> CGRect { super.editingRect(forBounds: bounds.insetBy(dx: inset, dy: 0)) }
    override func placeholderRect(forBounds bounds: CGRect) -> CGRect { super.placeholderRect(forBounds: bounds.insetBy(dx: inset, dy: 0)) }
}

/// A choice from a short list: a `.btn--sm` that opens a menu and shows the
/// chosen title.
final class SelectButton: UIButton {
    var onChange: ((String) -> Void)?

    /// A pick from a flat list; the button shows the chosen title. The
    /// `disabled` values show but cannot be chosen.
    convenience init(options: [(value: String, title: String)], selected: String?, disabled: Set<String> = []) {
        self.init(style: ())
        changesSelectionAsPrimaryAction = true
        menu = UIMenu(children: options.map { option in
            UIAction(title: option.title, attributes: disabled.contains(option.value) ? .disabled : [],
                     state: option.value == selected ? .on : .off) { [weak self] _ in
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
