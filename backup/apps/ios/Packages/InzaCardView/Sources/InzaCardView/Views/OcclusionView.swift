// An occlusion image with its masks. Shapes are in the image's natural
// pixels and scale with the view.
//
//   covered   – an opaque grey fill
//   active    – the same fill with a focus-orange outline (the asked mask)
//   uncovered – nothing, except the asked mask after the reveal, which keeps
//               a dashed focus outline so the learner sees what was asked

import UIKit

final class OcclusionView: UIView {
    private let node: OcclusionNode
    private let imageView = UIImageView()
    private let placeholder = UIView()
    private let icon = UIImageView()
    private let caption = UILabel()
    private let overlay: MaskOverlay
    private let maxWidth: CGFloat = 640

    init(node: OcclusionNode, provider: CardMediaProvider?, traits: UITraitCollection) {
        self.node = node
        overlay = MaskOverlay(node: node)
        super.init(frame: .zero)
        clipsToBounds = true
        layer.cornerRadius = 10
        layer.cornerCurve = .continuous
        placeholder.backgroundColor = Palette.sunk
        icon.image = UIImage(systemName: "photo", withConfiguration: UIImage.SymbolConfiguration(pointSize: 28, weight: .light))
        icon.tintColor = Palette.ink3
        icon.contentMode = .center
        caption.text = node.alt
        caption.textAlignment = .center
        caption.numberOfLines = 2
        caption.font = CardFonts.ui(CardFonts.scaled(13, traits), weight: 400)
        caption.textColor = Palette.ink3
        imageView.contentMode = .scaleToFill
        addSubview(placeholder)
        placeholder.addSubview(icon)
        placeholder.addSubview(caption)
        addSubview(imageView)
        addSubview(overlay)
        isAccessibilityElement = true
        accessibilityTraits = .image
        let asked = node.masks.first(where: \.active).map { " Asked: region \($0.id)." } ?? ""
        accessibilityLabel = node.alt + asked
        provider?.loadImage(src: node.src) { [weak self] image in
            guard let self, let image else { return }
            self.imageView.image = image
            self.placeholder.isHidden = true
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let width = min(size.width, maxWidth)
        let aspect = node.width > 0 && node.height > 0 ? node.height / node.width : 0.75
        return CGSize(width: width, height: ceil(width * aspect))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        placeholder.frame = bounds
        imageView.frame = bounds
        overlay.frame = bounds
        // The icon and alt text sit at the top, where masks are less likely
        // to hide them entirely.
        icon.frame = CGRect(x: 0, y: 12, width: bounds.width, height: 32)
        caption.frame = CGRect(x: 16, y: icon.frame.maxY + 2, width: bounds.width - 32, height: 20)
    }
}

private final class MaskOverlay: UIView {
    let node: OcclusionNode

    init(node: OcclusionNode) {
        self.node = node
        super.init(frame: .zero)
        isOpaque = false
        backgroundColor = .clear
        contentMode = .redraw
        isUserInteractionEnabled = false
    }

    required init?(coder: NSCoder) { fatalError() }

    private func path(_ shape: Shape, scale: CGFloat) -> UIBezierPath? {
        switch shape {
        case let .rect(x, y, w, h):
            return UIBezierPath(roundedRect: CGRect(x: x * scale, y: y * scale, width: w * scale, height: h * scale), cornerRadius: 3)
        case let .ellipse(x, y, w, h):
            return UIBezierPath(ovalIn: CGRect(x: x * scale, y: y * scale, width: w * scale, height: h * scale))
        case let .polygon(points):
            guard let first = points.first else { return nil }
            let path = UIBezierPath()
            path.move(to: CGPoint(x: first.x * scale, y: first.y * scale))
            for point in points.dropFirst() { path.addLine(to: CGPoint(x: point.x * scale, y: point.y * scale)) }
            path.close()
            return path
        case .unknown:
            return nil
        }
    }

    override func draw(_ rect: CGRect) {
        guard node.width > 0 else { return }
        let scale = bounds.width / node.width
        for mask in node.masks {
            for shape in mask.shapes {
                guard let path = path(shape, scale: scale) else { continue }
                switch mask.state {
                case .covered:
                    Palette.heat2.setFill()
                    path.fill()
                    Palette.ink3.setStroke()
                    path.lineWidth = 1
                    path.stroke()
                case .active:
                    Palette.heat2.setFill()
                    path.fill()
                    Palette.focus.setStroke()
                    path.lineWidth = 3
                    path.stroke()
                case .uncovered:
                    guard mask.active else { continue }
                    Palette.focus.setStroke()
                    path.lineWidth = 2
                    path.setLineDash([6, 4], count: 2, phase: 0)
                    path.stroke()
                }
            }
        }
    }
}
