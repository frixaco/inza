// A read-only TextKit 2 text view that sizes itself to its text.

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
