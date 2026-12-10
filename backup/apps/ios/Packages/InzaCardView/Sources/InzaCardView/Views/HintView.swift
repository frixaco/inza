// A collapsed section (the hint): a ghost button that opens it in place.

import UIKit

final class HintView: UIView {
    private let button = UIButton(type: .system)
    private let content: ColumnView
    private let gap: CGFloat = 8
    private(set) var isOpen = false
    private let traits: UITraitCollection

    init(content: ColumnView, traits: UITraitCollection) {
        self.content = content
        self.traits = traits
        super.init(frame: .zero)
        content.isHidden = true
        addSubview(button)
        addSubview(content)
        updateButton()
        button.addAction(UIAction { [weak self] _ in self?.toggle() }, for: .primaryActionTriggered)
    }

    required init?(coder: NSCoder) { fatalError() }

    func toggle() {
        isOpen.toggle()
        content.isHidden = !isOpen
        updateButton()
        invalidateCardLayout()
        UIAccessibility.post(notification: .layoutChanged, argument: isOpen ? content : button)
    }

    private func updateButton() {
        // `.btn--ghost.btn--sm`: no face, ink-2 legend, 36pt high.
        var config = UIButton.Configuration.plain()
        config.attributedTitle = AttributedString(isOpen ? "Hide hint" : "Show hint", attributes: AttributeContainer([
            .font: CardFonts.ui(CardFonts.scaled(14, traits), weight: 500),
        ]))
        config.image = UIImage(systemName: isOpen ? "chevron.down" : "chevron.right",
                               withConfiguration: UIImage.SymbolConfiguration(pointSize: CardFonts.scaled(11, traits), weight: .semibold))
        config.imagePadding = 6
        config.baseForegroundColor = Palette.ink2
        config.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: 12, bottom: 0, trailing: 12)
        config.background.cornerRadius = 10
        button.configuration = config
        button.configurationUpdateHandler = { button in
            var config = button.configuration
            config?.background.backgroundColor = button.isHighlighted ? Palette.sunk : .clear
            button.configuration = config
        }
        button.accessibilityValue = isOpen ? "expanded" : "collapsed"
    }

    private func buttonSize(_ width: CGFloat) -> CGSize {
        let fit = button.sizeThatFits(CGSize(width: width, height: 44))
        return CGSize(width: min(width, ceil(fit.width)), height: 36)
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let b = buttonSize(size.width)
        guard isOpen else { return CGSize(width: size.width, height: b.height) }
        let c = content.sizeThatFits(CGSize(width: size.width, height: .greatestFiniteMagnitude))
        return CGSize(width: size.width, height: b.height + gap + ceil(c.height))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = buttonSize(bounds.width)
        button.frame = CGRect(x: (bounds.width - b.width) / 2, y: 0, width: b.width, height: b.height)
        content.frame = CGRect(x: 0, y: b.height + gap, width: bounds.width, height: max(0, bounds.height - b.height - gap))
    }
}
