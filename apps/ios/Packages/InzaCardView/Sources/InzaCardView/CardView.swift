// The public painter view: draws one side of one card from its card tree.

import UIKit

/// Draws a `Card` (the `inza-render` card tree) natively with TextKit 2.
///
///     let view = CardView()
///     try view.show(json: cardJSON)   // serde JSON of `inza_render::Card`
///
/// The view sizes itself: its intrinsic height follows its width, so it
/// works in Auto Layout and in manual layout through `sizeThatFits`.
/// It rebuilds on light/dark and Dynamic Type changes.
@MainActor
public final class CardView: UIView {
    public private(set) var card: Card?

    public var configuration = CardConfiguration() {
        didSet { rebuild() }
    }

    /// What the learner typed into the card's inputs, by slot.
    public let typedInputs = TypedInputStore()

    /// The smallest height of the card; content centers vertically in it,
    /// like `.card__face`.
    public var minimumHeight: CGFloat = 0 {
        didSet { contentSizeDidChange() }
    }

    /// Called when the content height changes (a hint opens, an image loads).
    public var onContentSizeChange: (() -> Void)?

    private var content: ColumnView?
    private var lastWidth: CGFloat = 0

    public override init(frame: CGRect) {
        super.init(frame: frame)
        CardFonts.register()
        layer.cornerCurve = .continuous
        registerForTraitChanges([
            UITraitUserInterfaceStyle.self, UITraitPreferredContentSizeCategory.self, UITraitLayoutDirection.self,
        ]) { (view: CardView, previous: UITraitCollection) in
            view.updateSurface()
            if previous.preferredContentSizeCategory != view.traitCollection.preferredContentSizeCategory
                || previous.userInterfaceStyle != view.traitCollection.userInterfaceStyle {
                view.rebuild()
            }
        }
        updateSurface()
    }

    public convenience init(card: Card, configuration: CardConfiguration = CardConfiguration()) {
        self.init(frame: .zero)
        self.configuration = configuration
        show(card)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// Shows a card side.
    public func show(_ card: Card) {
        self.card = card
        rebuild()
    }

    /// Decodes the serde JSON of an `inza_render::Card` and shows it.
    public func show(json: Data) throws {
        show(try Card.decode(json))
    }

    // MARK: Layout

    private var padding: UIEdgeInsets {
        guard configuration.showsSurface else { return .zero }
        // `.card__face` padding: 24 24 40, a little tighter on phones.
        let side: CGFloat = bounds.width > 0 && bounds.width < 360 ? 16 : 24
        return UIEdgeInsets(top: 24, left: side, bottom: 32, right: side)
    }

    private func rebuild() {
        content?.removeFromSuperview()
        content = nil
        guard let card else { return }
        let painter = Painter(card: card, config: configuration, traits: traitCollection, store: typedInputs)
        let built = painter.build()
        addSubview(built)
        content = built
        updateSurface()
        contentSizeDidChange()
        setNeedsLayout()
    }

    func contentSizeDidChange() {
        invalidateIntrinsicContentSize()
        setNeedsLayout()
        onContentSizeChange?()
    }

    private func contentHeight(width: CGFloat) -> CGFloat {
        guard let content else { return 0 }
        let p = padding
        let fit = content.sizeThatFits(CGSize(width: max(0, width - p.left - p.right), height: .greatestFiniteMagnitude))
        return ceil(fit.height) + p.top + p.bottom
    }

    public override func sizeThatFits(_ size: CGSize) -> CGSize {
        CGSize(width: size.width, height: max(minimumHeight, contentHeight(width: size.width)))
    }

    public override var intrinsicContentSize: CGSize {
        guard bounds.width > 0 else { return CGSize(width: UIView.noIntrinsicMetric, height: UIView.noIntrinsicMetric) }
        return CGSize(width: UIView.noIntrinsicMetric, height: max(minimumHeight, contentHeight(width: bounds.width)))
    }

    public override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.width != lastWidth {
            lastWidth = bounds.width
            invalidateIntrinsicContentSize()
        }
        guard let content else { return }
        let p = padding
        let width = max(0, bounds.width - p.left - p.right)
        let height = contentHeight(width: bounds.width) - p.top - p.bottom
        let free = max(0, bounds.height - p.top - p.bottom - height)
        content.frame = CGRect(x: p.left, y: p.top + free / 2, width: width, height: height)
        updateShadowPath()
    }

    // MARK: Surface

    /// `.card`: surface, 1px line border, 14pt corners, `--shadow`.
    private func updateSurface() {
        guard configuration.showsSurface else {
            backgroundColor = .clear
            layer.borderWidth = 0
            layer.shadowOpacity = 0
            return
        }
        backgroundColor = Palette.surface
        layer.cornerRadius = 14
        layer.borderWidth = 1
        layer.borderColor = Palette.line.resolvedColor(with: traitCollection).cgColor
        layer.shadowColor = Palette.shadow.resolvedColor(with: traitCollection).cgColor
        layer.shadowOpacity = 1
        layer.shadowRadius = 1
        layer.shadowOffset = CGSize(width: 0, height: 1)
    }

    private func updateShadowPath() {
        guard configuration.showsSurface else { return }
        layer.shadowPath = UIBezierPath(roundedRect: bounds, cornerRadius: 14).cgPath
    }
}
