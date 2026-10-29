// Views for block content other than plain text and tables.

import UIKit

/// `pre`: monospaced, never wrapped, scrolls sideways when wider than the card.
final class CodeBlockView: UIView {
    private let scroll = UIScrollView()
    private let text: CardTextView
    private let inset: CGFloat = 12

    init(_ attributed: NSAttributedString) {
        text = CardTextView(attributed)
        super.init(frame: .zero)
        backgroundColor = Palette.sunk
        layer.cornerRadius = 8
        layer.cornerCurve = .continuous
        clipsToBounds = true
        scroll.showsHorizontalScrollIndicator = true
        scroll.showsVerticalScrollIndicator = false
        scroll.alwaysBounceVertical = false
        scroll.hideScrollEdgeEffects()
        scroll.addSubview(text)
        addSubview(scroll)
    }

    required init?(coder: NSCoder) { fatalError() }

    private func textSize() -> CGSize {
        let width = text.naturalWidth
        return CGSize(width: width, height: text.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height)
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        CGSize(width: size.width, height: textSize().height + inset * 2)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let size = textSize()
        scroll.frame = bounds
        text.frame = CGRect(x: inset, y: inset, width: size.width, height: size.height)
        scroll.contentSize = CGSize(width: size.width + inset * 2, height: bounds.height)
    }
}

/// `blockquote`: indented, with a bar on the leading side.
final class QuoteView: UIView {
    let content: ColumnView
    private let bar = UIView()

    init(_ content: ColumnView) {
        self.content = content
        super.init(frame: .zero)
        bar.backgroundColor = Palette.lineStrong
        bar.layer.cornerRadius = 1.5
        addSubview(bar)
        addSubview(content)
    }

    required init?(coder: NSCoder) { fatalError() }

    private let indent: CGFloat = 16

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let i = Nesting.indent(indent, width: size.width)
        let fit = content.sizeThatFits(CGSize(width: size.width - i, height: size.height))
        return CGSize(width: size.width, height: fit.height)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        let i = Nesting.indent(indent, width: bounds.width)
        bar.isHidden = i == 0
        bar.frame = CGRect(x: rtl ? bounds.width - 3 : 0, y: 0, width: 3, height: bounds.height)
        content.frame = CGRect(x: rtl ? 0 : i, y: 0, width: bounds.width - i, height: bounds.height)
    }
}

/// Content indented on the leading side (`dd`).
final class IndentView: UIView {
    let content: UIView
    let indent: CGFloat

    init(_ content: UIView, indent: CGFloat) {
        self.content = content
        self.indent = indent
        super.init(frame: .zero)
        addSubview(content)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let i = Nesting.indent(indent, width: size.width)
        let fit = content.sizeThatFits(CGSize(width: size.width - i, height: size.height))
        return CGSize(width: size.width, height: fit.height)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        let i = Nesting.indent(indent, width: bounds.width)
        content.frame = CGRect(x: rtl ? 0 : i, y: 0, width: bounds.width - i, height: bounds.height)
    }
}

/// `ul` / `ol`: the core computes each marker; this view draws them in a
/// gutter as wide as the widest marker.
final class ListView: UIView {
    private var rows: [(marker: CardLabelView?, content: ColumnView)] = []
    private let gap: CGFloat = 8
    var itemSpacing: CGFloat = 4
    private let minimumGutter: CGFloat

    init(minimumGutter: CGFloat) {
        self.minimumGutter = minimumGutter
        super.init(frame: .zero)
    }

    required init?(coder: NSCoder) { fatalError() }

    func add(marker: NSAttributedString?, content: ColumnView) {
        let markerView = marker.map(CardLabelView.init)
        if let markerView { addSubview(markerView) }
        addSubview(content)
        rows.append((markerView, content))
    }

    private var gutter: CGFloat {
        max(minimumGutter, rows.compactMap { $0.marker?.naturalWidth }.max() ?? 0)
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        CGSize(width: size.width, height: layout(width: size.width, apply: false))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        _ = layout(width: bounds.width, apply: true)
    }

    private func layout(width: CGFloat, apply: Bool) -> CGFloat {
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        // Too deep to indent again: each marker goes on its own line above
        // its item, so the text keeps a readable width.
        let stacked = Nesting.indent(self.gutter + gap, width: width) == 0
        let gutter = stacked ? width : self.gutter
        let contentWidth = stacked ? width : max(0, width - gutter - gap)
        var y: CGFloat = 0
        for (index, row) in rows.enumerated() {
            if index > 0 { y += itemSpacing }
            var markerHeight: CGFloat = 0
            if let marker = row.marker {
                let fit = marker.sizeThatFits(CGSize(width: gutter, height: .greatestFiniteMagnitude))
                markerHeight = ceil(fit.height)
                if apply {
                    // Markers align to the end of the gutter, next to the text.
                    let x = stacked ? (rtl ? width - fit.width : 0) : (rtl ? width - gutter : gutter - fit.width)
                    marker.frame = CGRect(x: x, y: y, width: fit.width, height: markerHeight)
                }
            }
            let top = stacked ? y + markerHeight : y
            let contentHeight = ceil(row.content.sizeThatFits(CGSize(width: contentWidth, height: .greatestFiniteMagnitude)).height)
            if apply {
                row.content.frame = CGRect(x: rtl || stacked ? 0 : gutter + gap, y: top, width: contentWidth, height: contentHeight)
            }
            y = stacked ? top + contentHeight : y + max(contentHeight, markerHeight)
        }
        return y
    }
}

/// Block math: a box until a `CardMathRenderer` is set. It shows the MathML
/// source, so the content stays visible and the hook is easy to find.
final class MathPlaceholderView: UIView {
    private let label = UILabel()
    private let caption = UILabel()

    init(mathml: String, fontSize: CGFloat, color: UIColor) {
        super.init(frame: .zero)
        backgroundColor = Palette.sunk
        layer.cornerRadius = 8
        layer.cornerCurve = .continuous
        caption.text = "MathML · layout pending"
        caption.font = CardFonts.ui(fontSize * 0.5, weight: 500)
        caption.textColor = Palette.ink3
        label.text = mathml
        label.numberOfLines = 0
        label.lineBreakMode = .byCharWrapping
        label.font = CardFonts.mono(max(11, fontSize * 0.5))
        label.textColor = color
        addSubview(caption)
        addSubview(label)
        isAccessibilityElement = true
        accessibilityLabel = "Math"
        accessibilityValue = mathml
    }

    required init?(coder: NSCoder) { fatalError() }

    private let inset: CGFloat = 10

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let width = size.width - inset * 2
        let captionHeight = caption.sizeThatFits(CGSize(width: width, height: 1000)).height
        let labelHeight = label.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        return CGSize(width: size.width, height: ceil(captionHeight + 4 + labelHeight + inset * 2))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let width = bounds.width - inset * 2
        let captionHeight = ceil(caption.sizeThatFits(CGSize(width: width, height: 1000)).height)
        caption.frame = CGRect(x: inset, y: inset, width: width, height: captionHeight)
        label.frame = CGRect(x: inset, y: inset + captionHeight + 4, width: width, height: bounds.height - captionHeight - 4 - inset * 2)
    }
}

/// A view from a `CardMathRenderer`, centered on its own line. A formula
/// wider than the line (the renderer scales it down only so far) scrolls
/// sideways, like a code block.
final class HostedMathView: UIView {
    let content: UIView
    private let scroll = UIScrollView()

    init(_ content: UIView) {
        self.content = content
        super.init(frame: .zero)
        scroll.showsVerticalScrollIndicator = false
        scroll.alwaysBounceVertical = false
        scroll.hideScrollEdgeEffects()
        scroll.addSubview(content)
        addSubview(scroll)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let fit = content.sizeThatFits(size)
        return CGSize(width: size.width, height: fit.height)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        scroll.frame = bounds
        let fit = content.sizeThatFits(bounds.size)
        let width = ceil(fit.width)
        let x = width < bounds.width ? (bounds.width - width) / 2 : 0
        content.frame = CGRect(x: x, y: 0, width: width, height: bounds.height)
        scroll.contentSize = CGSize(width: max(width, bounds.width), height: bounds.height)
    }
}

/// How deep nesting stays readable: a quote, an indent or a list indents
/// only while its content keeps at least `minimumContent` points. Past
/// that (dozens of nested quotes), the text would get no width at all.
enum Nesting {
    static let minimumContent: CGFloat = 160

    static func indent(_ indent: CGFloat, width: CGFloat) -> CGFloat {
        width - indent >= minimumContent ? indent : 0
    }
}
