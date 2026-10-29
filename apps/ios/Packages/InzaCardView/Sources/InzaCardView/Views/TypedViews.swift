// Typed answers: input fields on the front, comparisons on the back.

import UIKit

/// What the learner typed, by slot. The host reads it on the reveal and
/// compares through the core (`compare_typed`).
@MainActor
public final class TypedInputStore {
    public private(set) var values: [UInt32: String] = [:]
    public var onChange: ((UInt32, String) -> Void)?
    /// Return in an input: the host reveals the answer.
    public var onSubmit: (() -> Void)?

    public init() {}

    public func set(_ text: String, slot: UInt32) {
        values[slot] = text
        onChange?(slot, text)
    }

    /// Clears every slot, for the next card.
    public func reset() {
        values = [:]
    }
}

/// A text field styled like the design system's inputs (`.numfield`):
/// surface, 1px strong border, 10pt corners, focus outline.
final class TypedField: UITextField, UITextFieldDelegate {
    let slot: UInt32
    private weak var store: TypedInputStore?

    init(slot: UInt32, placeholder: String?, font: UIFont, store: TypedInputStore?, corner: CGFloat) {
        self.slot = slot
        self.store = store
        super.init(frame: .zero)
        self.font = font
        textColor = Palette.ink
        tintColor = Palette.focus
        backgroundColor = Palette.surface
        layer.cornerRadius = corner
        layer.cornerCurve = .continuous
        layer.borderWidth = 1
        autocorrectionType = .no
        autocapitalizationType = .none
        spellCheckingType = .no
        smartQuotesType = .no
        smartDashesType = .no
        returnKeyType = .done
        delegate = self
        text = store?.values[slot]
        if let placeholder {
            attributedPlaceholder = NSAttributedString(string: placeholder, attributes: [
                .foregroundColor: Palette.ink3, .font: font,
            ])
        }
        accessibilityLabel = placeholder.map { "Answer, hint: \($0)" } ?? "Answer"
        addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.store?.set(self.text ?? "", slot: self.slot)
        }, for: .editingChanged)
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (field: TypedField, _: UITraitCollection) in
            field.updateBorder()
        }
        updateBorder()
    }

    required init?(coder: NSCoder) { fatalError() }

    private func updateBorder() {
        let color = isEditing ? Palette.focus : Palette.lineStrong
        layer.borderColor = color.resolvedColor(with: traitCollection).cgColor
        layer.borderWidth = isEditing ? 2 : 1
    }

    func textFieldDidBeginEditing(_ textField: UITextField) { updateBorder() }
    func textFieldDidEndEditing(_ textField: UITextField) { updateBorder() }
    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        textField.resignFirstResponder()
        store?.onSubmit?()
        return true
    }

    private let inset: CGFloat = 10
    override func textRect(forBounds bounds: CGRect) -> CGRect { bounds.insetBy(dx: inset, dy: 0) }
    override func editingRect(forBounds bounds: CGRect) -> CGRect { bounds.insetBy(dx: inset, dy: 0) }
    override func placeholderRect(forBounds bounds: CGRect) -> CGRect { bounds.insetBy(dx: inset, dy: 0) }
}

/// The whole-field input (`typed_input`): a full-width 44pt field.
final class TypedInputView: UIView {
    let field: TypedField

    init(field: TypedField) {
        self.field = field
        super.init(frame: .zero)
        addSubview(field)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let height = max(44, ceil((field.font?.lineHeight ?? 20) + 20))
        return CGSize(width: min(size.width, 420), height: height)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        field.frame = bounds
    }
}

/// A live view inside a line of text: a typed-answer field in place of a
/// hidden cloze answer, or hosted inline math. The attachment keeps the
/// view's room in the line (`bounds.origin.y` is the offset below the
/// baseline); `CardTextView` lays the view out over it.
final class ViewAttachment: NSTextAttachment {
    let view: UIView

    init(view: UIView, bounds: CGRect) {
        self.view = view
        super.init(data: nil, ofType: nil)
        self.bounds = bounds
        // TextKit draws nothing here; `CardTextView` places `view` over it.
        image = UIGraphicsImageRenderer(size: bounds.size).image { _ in }
    }

    /// An attachment for a typed-answer field in a line set in `font`.
    @MainActor convenience init(field: TypedField, font: UIFont) {
        let placeholderWidth = (field.attributedPlaceholder?.size().width ?? 0) + 24
        let width = ceil(max(font.pointSize * 3, placeholderWidth))
        let height = ceil(font.lineHeight + 6)
        self.init(view: field, bounds: CGRect(x: 0, y: font.descender - 3, width: width, height: height))
    }

    required init?(coder: NSCoder) { fatalError() }
}

/// The comparison for one slot after the reveal: what the learner typed,
/// with wrong characters struck in the Again ink, and the expected answer
/// with missing characters marked in the Good ink.
final class TypedResultView: UIView {
    private let column = ColumnView()

    init(expected: String?, comparison: TypedComparison?, env: TextEnv, traits: UITraitCollection) {
        super.init(frame: .zero)
        addSubview(column)
        let font = CardFonts.card(env.size, .medium)
        let legendFont = CardFonts.ui(CardFonts.scaled(13, traits), weight: 500)
        let paragraph = NSMutableParagraphStyle()
        paragraph.alignment = env.alignment

        func legend(_ text: String) {
            let label = UILabel()
            label.text = text
            label.font = legendFont
            label.textColor = Palette.ink3
            column.add(label, spacing: column.isEmpty ? 0 : 10, align: env.alignment == .center ? .center : .leading)
        }
        func line(_ text: NSAttributedString) {
            let view = CardTextView(text)
            column.add(view, spacing: 2, align: env.alignment == .center ? .center : .leading)
        }
        func run(_ text: String, color: UIColor = Palette.ink, extra: [NSAttributedString.Key: Any] = [:]) -> NSAttributedString {
            var attrs: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: color, .paragraphStyle: paragraph]
            attrs.merge(extra) { $1 }
            return NSAttributedString(string: text, attributes: attrs)
        }

        guard let comparison else {
            legend("Answer")
            line(run(expected ?? "—"))
            return
        }
        if comparison.correct {
            legend("Typed · correct")
            let text = NSMutableAttributedString()
            let check = NSTextAttachment(image: UIImage(systemName: "checkmark", withConfiguration: UIImage.SymbolConfiguration(font: font))!.withTintColor(Palette.goodInk, renderingMode: .alwaysOriginal))
            text.append(NSAttributedString(attachment: check))
            text.append(run(" " + comparison.typed, color: Palette.goodInk))
            line(text)
            return
        }
        legend("Typed")
        let typed = NSMutableAttributedString()
        for segment in comparison.segments {
            switch segment.kind {
            case .same: typed.append(run(segment.text))
            case .extra: typed.append(run(segment.text, color: Palette.againInk, extra: [
                .strikethroughStyle: NSUnderlineStyle.single.rawValue,
                .backgroundColor: Palette.again.withAlphaComponent(0.12),
            ]))
            case .missing: break
            }
        }
        if typed.length == 0 { typed.append(run("—", color: Palette.ink3)) }
        line(typed)
        legend("Answer")
        let answer = NSMutableAttributedString()
        for segment in comparison.segments {
            switch segment.kind {
            case .same: answer.append(run(segment.text))
            case .missing: answer.append(run(segment.text, color: Palette.goodInk, extra: [
                .underlineStyle: NSUnderlineStyle.thick.rawValue,
                .backgroundColor: Palette.good.withAlphaComponent(0.12),
            ]))
            case .extra: break
            }
        }
        line(answer)
        accessibilityElements = column.items.map(\.view)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize { column.sizeThatFits(size) }

    override func layoutSubviews() {
        super.layoutSubviews()
        column.frame = bounds
    }
}
