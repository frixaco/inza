// Read-only TextKit 2 text views that size themselves to their text.

import UIKit

final class CardTextView: UITextView {
    init(_ text: NSAttributedString) {
        // A nil text container gives a TextKit 2 (NSTextLayoutManager) view.
        // Never touch `layoutManager`: that switches the view to TextKit 1.
        super.init(frame: .zero, textContainer: nil)
        isEditable = false
        isScrollEnabled = false
        isSelectable = true
        backgroundColor = .clear
        textContainerInset = .zero
        textContainer.lineFragmentPadding = 0
        linkTextAttributes = [
            .foregroundColor: Palette.ink,
            .underlineStyle: NSUnderlineStyle.single.rawValue,
            .underlineColor: Palette.ink3,
        ]
        attributedText = text
        hideScrollEdgeEffects()
        text.enumerateAttribute(.attachment, in: NSRange(location: 0, length: text.length)) { value, range, _ in
            guard let attachment = value as? ViewAttachment else { return }
            inlineViews.append((attachment, range.location))
            addSubview(attachment.view)
        }
    }

    /// Views in the text (inputs, math) and their character offsets.
    private var inlineViews: [(attachment: ViewAttachment, offset: Int)] = []

    override func layoutSubviews() {
        super.layoutSubviews()
        guard !inlineViews.isEmpty, let layout = textLayoutManager, let content = layout.textContentManager else { return }
        layout.ensureLayout(for: layout.documentRange)
        for (attachment, offset) in inlineViews {
            guard let start = content.location(content.documentRange.location, offsetBy: offset),
                  let end = content.location(start, offsetBy: 1),
                  let range = NSTextRange(location: start, end: end) else { continue }
            var segment = CGRect.null
            layout.enumerateTextSegments(in: range, type: .standard, options: []) { _, frame, _, _ in
                segment = frame
                return false
            }
            guard !segment.isNull, let baseline = baseline(at: start, layout: layout, content: content) else { continue }
            // `bounds.origin.y` is the attachment's offset below the baseline.
            let size = attachment.bounds.size
            attachment.view.frame = CGRect(
                x: segment.minX + textContainerInset.left,
                y: baseline - size.height - attachment.bounds.minY + textContainerInset.top,
                width: size.width, height: size.height)
        }
    }

    /// The baseline of the line holding `location`, in text container space.
    private func baseline(at location: NSTextLocation, layout: NSTextLayoutManager, content: NSTextContentManager) -> CGFloat? {
        guard let fragment = layout.textLayoutFragment(for: location),
              let element = fragment.textElement?.elementRange else { return nil }
        let offset = content.offset(from: element.location, to: location)
        let line = fragment.textLineFragments.first { $0.characterRange.contains(offset) } ?? fragment.textLineFragments.first
        guard let line else { return nil }
        return fragment.layoutFragmentFrame.minY + line.typographicBounds.minY + line.glyphOrigin.y
    }

    required init?(coder: NSCoder) { fatalError() }

    /// The width of the text on one line, without wrapping. The text never
    /// changes after init (a trait change builds new views).
    private(set) lazy var naturalWidth: CGFloat = {
        let rect = attributedText.boundingRect(
            with: CGSize(width: 100_000, height: CGFloat.greatestFiniteMagnitude),
            options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil)
        return ceil(rect.width) + 1
    }()

    private var sizes: [CGFloat: CGSize] = [:]

    /// Width: the natural width, at most the proposed width. Height: the
    /// laid-out height at that width. Each width is measured once.
    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let width = min(naturalWidth, size.width)
        if let s = sizes[width] { return s }
        let fit = super.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude))
        let s = CGSize(width: width, height: ceil(fit.height))
        sizes[width] = s
        return s
    }
}

extension UIScrollView {
    /// Text and code inside a card never scroll vertically; the iOS 26
    /// scroll edge blur would smear their first and last lines.
    func hideScrollEdgeEffects() {
        if #available(iOS 26.0, *) {
            topEdgeEffect.isHidden = true
            bottomEdgeEffect.isHidden = true
            leftEdgeEffect.isHidden = true
            rightEdgeEffect.isHidden = true
        }
    }
}

/// Read-only text that TextKit 2 lays out and this view draws itself: no
/// selection, links or inline views. A `UITextView` costs about 1 ms to
/// make and observes notifications that every other text view posts, so a
/// 100 × 8 table of them took seconds. Table cells and list markers use
/// this view unless their text has a link or an inline view.
final class CardLabelView: UIView {
    let text: NSAttributedString
    private let storage = NSTextContentStorage()
    private let layout = NSTextLayoutManager()
    private let container = NSTextContainer(size: .zero)

    init(_ text: NSAttributedString) {
        self.text = text
        super.init(frame: .zero)
        isOpaque = false
        backgroundColor = .clear
        contentMode = .redraw
        container.lineFragmentPadding = 0
        layout.textContainer = container
        storage.addTextLayoutManager(layout)
        storage.attributedString = text
        isAccessibilityElement = true
        accessibilityLabel = text.string
        accessibilityTraits = .staticText
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: CardLabelView, _: UITraitCollection) in
            view.setNeedsDisplay()
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    /// Can this view show `text`? Not with links or attachments.
    static func canShow(_ text: NSAttributedString) -> Bool {
        var plain = true
        text.enumerateAttributes(in: NSRange(location: 0, length: text.length)) { attrs, _, stop in
            if attrs[.link] != nil || attrs[.attachment] != nil {
                plain = false
                stop.pointee = true
            }
        }
        return plain
    }

    /// Lays the text out at `width`; returns its height.
    private func height(width: CGFloat) -> CGFloat {
        if container.size.width != width { container.size = CGSize(width: width, height: 0) }
        var bottom: CGFloat = 0
        layout.enumerateTextLayoutFragments(from: layout.documentRange.location, options: [.ensuresLayout]) { fragment in
            bottom = max(bottom, fragment.layoutFragmentFrame.maxY)
            return true
        }
        return bottom
    }

    /// The width of the text on one line, without wrapping.
    private(set) lazy var naturalWidth: CGFloat = {
        let rect = text.boundingRect(
            with: CGSize(width: 100_000, height: CGFloat.greatestFiniteMagnitude),
            options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil)
        return ceil(rect.width) + 1
    }()

    private var sizes: [CGFloat: CGSize] = [:]

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let width = min(naturalWidth, size.width)
        if let s = sizes[width] { return s }
        let s = CGSize(width: width, height: ceil(height(width: width)))
        sizes[width] = s
        return s
    }

    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        _ = height(width: bounds.width)
        layout.enumerateTextLayoutFragments(from: layout.documentRange.location, options: [.ensuresLayout]) { fragment in
            let frame = fragment.layoutFragmentFrame
            if frame.minY > rect.maxY { return false }
            if frame.maxY >= rect.minY { fragment.draw(at: frame.origin, in: context) }
            return true
        }
    }
}
