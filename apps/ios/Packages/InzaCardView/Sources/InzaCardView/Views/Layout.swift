// Manual layout primitives. Every painter view answers `sizeThatFits` for a
// width, so the whole card lays out top to bottom without Auto Layout.

import UIKit

/// A vertical stack with per-item spacing and alignment.
final class ColumnView: UIView {
    enum Align { case fill, center, leading }

    struct Item {
        var view: UIView
        var spacing: CGFloat
        var align: Align
        var maxWidth: CGFloat?
    }

    private(set) var items: [Item] = []

    var padding: UIEdgeInsets = .zero {
        didSet { sizes = [:] }
    }

    func add(_ view: UIView, spacing: CGFloat = 0, align: Align = .fill, maxWidth: CGFloat? = nil) {
        items.append(Item(view: view, spacing: spacing, align: align, maxWidth: maxWidth))
        addSubview(view)
        sizes = [:]
    }

    var isEmpty: Bool { items.isEmpty }

    /// Measured sizes by width. Parents measure their children on every
    /// pass, so without this a nested card measures each text many times
    /// (a 1500-paragraph card took 15 s). `invalidateCardLayout` clears it.
    private var sizes: [CGFloat: CGSize] = [:]

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        if let s = sizes[size.width] { return s }
        let s = layout(width: size.width, apply: false)
        sizes[size.width] = s
        return s
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        _ = layout(width: bounds.width, apply: true)
    }

    private func layout(width: CGFloat, apply: Bool) -> CGSize {
        let available = max(0, width - padding.left - padding.right)
        var y = padding.top
        var used: CGFloat = 0
        var first = true
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        for item in items where !item.view.isHidden {
            if !first { y += item.spacing }
            first = false
            let w = min(available, item.maxWidth ?? available)
            let fit = item.view.sizeThatFits(CGSize(width: w, height: .greatestFiniteMagnitude))
            let viewWidth = item.align == .fill ? w : min(ceil(fit.width), w)
            let height = ceil(fit.height)
            let x: CGFloat = switch item.align {
            case .center: padding.left + (available - viewWidth) / 2
            case .leading, .fill: rtl ? padding.left + available - viewWidth : padding.left
            }
            if apply {
                item.view.frame = CGRect(x: x, y: y, width: viewWidth, height: height)
            }
            used = max(used, viewWidth)
            y += height
        }
        y += padding.bottom
        return CGSize(width: used + padding.left + padding.right, height: first ? 0 : y)
    }
}

/// A view that keeps its measured sizes until `invalidateCardLayout`.
protocol SizeCaching: UIView {
    func clearSizeCache()
}

extension ColumnView: SizeCaching {
    func clearSizeCache() { sizes = [:] }
}

/// Finds the enclosing card and asks it to lay out again (after a hint opens
/// or an image loads). Every container on the way forgets its sizes.
extension UIView {
    func invalidateCardLayout() {
        var view: UIView? = self
        while let current = view {
            (current as? SizeCaching)?.clearSizeCache()
            current.setNeedsLayout()
            current.invalidateIntrinsicContentSize()
            if let card = current as? CardView {
                card.contentSizeDidChange()
                return
            }
            view = current.superview
        }
    }
}

/// A 1pt line (`hr`, and the divider above the answer).
final class RuleView: UIView {
    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = Palette.line
        isAccessibilityElement = false
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        CGSize(width: size.width, height: 1)
    }
}

/// Fixed empty space.
final class SpacerView: UIView {
    let height: CGFloat
    init(height: CGFloat) {
        self.height = height
        super.init(frame: .zero)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize { CGSize(width: 0, height: height) }
}

/// A row of views that wraps onto more lines, centered or leading.
final class FlowView: UIView {
    var gap: CGFloat = 12
    var centered = true
    private var views: [UIView] = []

    func add(_ view: UIView) {
        views.append(view)
        addSubview(view)
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize { layout(width: size.width, apply: false) }

    override func layoutSubviews() {
        super.layoutSubviews()
        _ = layout(width: bounds.width, apply: true)
    }

    private func layout(width: CGFloat, apply: Bool) -> CGSize {
        var lines: [[(UIView, CGSize)]] = [[]]
        var lineWidth: CGFloat = 0
        for view in views {
            var fit = view.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude))
            fit.width = min(ceil(fit.width), width)
            fit.height = ceil(fit.height)
            if !lines[lines.count - 1].isEmpty && lineWidth + gap + fit.width > width {
                lines.append([])
                lineWidth = 0
            }
            lineWidth += (lines[lines.count - 1].isEmpty ? 0 : gap) + fit.width
            lines[lines.count - 1].append((view, fit))
        }
        var y: CGFloat = 0
        var used: CGFloat = 0
        for (index, line) in lines.enumerated() where !line.isEmpty {
            if index > 0 { y += gap }
            let total = line.reduce(0) { $0 + $1.1.width } + gap * CGFloat(line.count - 1)
            let height = line.map(\.1.height).max() ?? 0
            var x = centered ? (width - total) / 2 : 0
            for (view, fit) in line {
                if apply {
                    view.frame = CGRect(x: x, y: y + (height - fit.height) / 2, width: fit.width, height: fit.height)
                }
                x += fit.width + gap
            }
            used = max(used, total)
            y += height
        }
        return CGSize(width: used, height: y)
    }
}
