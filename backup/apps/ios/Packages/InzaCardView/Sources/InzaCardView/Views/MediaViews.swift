// Native media slots. Until blob loading exists they are placeholders: an
// image frame with its alt text, a play button, a video frame. A
// `CardMediaProvider` fills images in and plays audio and video.

import UIKit

/// Audio: a small pill button (`.btn--sm`) with a play icon and the label.
final class AudioButton: UIButton {
    let slot: MediaSlot
    weak var provider: CardMediaProvider?

    init(slot: MediaSlot, provider: CardMediaProvider?, traits: UITraitCollection) {
        self.slot = slot
        self.provider = provider
        super.init(frame: .zero)
        var config = UIButton.Configuration.plain()
        config.image = UIImage(systemName: "play.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: CardFonts.scaled(11, traits), weight: .semibold))
        config.imagePadding = 6
        config.baseForegroundColor = Palette.ink
        config.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: 12, bottom: 0, trailing: 14)
        if let label = slot.label {
            config.attributedTitle = AttributedString(label, attributes: AttributeContainer([
                .font: CardFonts.ui(CardFonts.scaled(14, traits), weight: 500),
            ]))
        }
        config.background.backgroundColor = Palette.surface
        config.background.strokeColor = Palette.lineStrong
        config.background.strokeWidth = 1
        config.background.cornerRadius = 999
        config.cornerStyle = .capsule
        configuration = config
        accessibilityLabel = "Play \(slot.label ?? "audio")"
        addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.provider?.play(self.slot)
        }, for: .primaryActionTriggered)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let fit = super.sizeThatFits(size)
        return CGSize(width: min(size.width, max(36, ceil(fit.width))), height: max(36, ceil(fit.height)))
    }
}

/// An image slot: the image once loaded, else a framed placeholder.
final class ImageSlotView: UIView {
    private let frameView = UIView()
    private let icon = UIImageView()
    private let caption = UILabel()
    private let imageView = UIImageView()
    private var aspect: CGFloat = 4.0 / 3.0
    private let maxWidth: CGFloat = 360

    init(slot: MediaSlot, provider: CardMediaProvider?, traits: UITraitCollection) {
        // The core's natural size reserves the room before the file loads.
        aspect = slot.aspectRatio ?? 4.0 / 3.0
        super.init(frame: .zero)
        frameView.backgroundColor = Palette.sunk
        frameView.layer.cornerRadius = 10
        frameView.layer.cornerCurve = .continuous
        frameView.clipsToBounds = true
        icon.image = UIImage(systemName: "photo", withConfiguration: UIImage.SymbolConfiguration(pointSize: 28, weight: .light))
        icon.tintColor = Palette.ink3
        icon.contentMode = .center
        caption.text = slot.alt
        caption.numberOfLines = 3
        caption.textAlignment = .center
        caption.font = CardFonts.ui(CardFonts.scaled(13, traits), weight: 400)
        caption.textColor = Palette.ink3
        imageView.contentMode = .scaleAspectFit
        frameView.addSubview(icon)
        frameView.addSubview(caption)
        frameView.addSubview(imageView)
        addSubview(frameView)
        isAccessibilityElement = true
        accessibilityTraits = .image
        accessibilityLabel = slot.alt
        provider?.loadImage(src: slot.src) { [weak self] image in
            guard let self, let image, image.size.width > 0 else { return }
            self.imageView.image = image
            self.aspect = image.size.width / image.size.height
            self.icon.isHidden = true
            self.caption.isHidden = true
            self.frameView.backgroundColor = .clear
            self.invalidateCardLayout()
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let width = min(size.width, maxWidth)
        return CGSize(width: width, height: ceil(width / aspect))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        frameView.frame = bounds
        imageView.frame = frameView.bounds
        let inner = bounds.insetBy(dx: 16, dy: 16)
        let captionHeight = ceil(caption.sizeThatFits(inner.size).height)
        icon.frame = CGRect(x: inner.minX, y: inner.midY - 22 - captionHeight / 2, width: inner.width, height: 36)
        caption.frame = CGRect(x: inner.minX, y: icon.frame.maxY + 8, width: inner.width, height: captionHeight)
    }
}

/// A video slot: a frame in the video's aspect ratio (16:9 when unknown)
/// with a play button and the label.
final class VideoSlotView: UIView {
    private let play = UIButton(type: .system)
    private let aspect: CGFloat
    private let caption = UILabel()
    private let maxWidth: CGFloat = 420
    let slot: MediaSlot
    weak var provider: CardMediaProvider?

    init(slot: MediaSlot, provider: CardMediaProvider?, traits: UITraitCollection) {
        self.slot = slot
        self.provider = provider
        aspect = slot.aspectRatio ?? 16.0 / 9.0
        super.init(frame: .zero)
        backgroundColor = Palette.sunk
        layer.cornerRadius = 10
        layer.cornerCurve = .continuous
        var config = UIButton.Configuration.filled()
        config.image = UIImage(systemName: "play.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 18, weight: .semibold))
        config.baseBackgroundColor = Palette.surface
        config.baseForegroundColor = Palette.ink
        config.cornerStyle = .capsule
        config.background.strokeColor = Palette.lineStrong
        config.background.strokeWidth = 1
        play.configuration = config
        play.accessibilityLabel = "Play \(slot.label ?? "video")"
        play.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.provider?.play(self.slot)
        }, for: .primaryActionTriggered)
        caption.text = slot.label ?? "Video"
        caption.textAlignment = .center
        caption.numberOfLines = 2
        caption.font = CardFonts.ui(CardFonts.scaled(13, traits), weight: 400)
        caption.textColor = Palette.ink3
        addSubview(play)
        addSubview(caption)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let width = min(size.width, maxWidth)
        return CGSize(width: width, height: ceil(width / aspect))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let side: CGFloat = 52
        let captionHeight = ceil(caption.sizeThatFits(CGSize(width: bounds.width - 32, height: 100)).height)
        let top = (bounds.height - side - 8 - captionHeight) / 2
        play.frame = CGRect(x: (bounds.width - side) / 2, y: top, width: side, height: side)
        caption.frame = CGRect(x: 16, y: play.frame.maxY + 8, width: bounds.width - 32, height: captionHeight)
    }
}

@MainActor
enum MediaViews {
    static func view(for slot: MediaSlot, provider: CardMediaProvider?, traits: UITraitCollection) -> UIView {
        switch slot.kind {
        case .audio: AudioButton(slot: slot, provider: provider, traits: traits)
        case .image: ImageSlotView(slot: slot, provider: provider, traits: traits)
        case .video: VideoSlotView(slot: slot, provider: provider, traits: traits)
        }
    }
}

/// Text with audio buttons beside it (linked audio, `beside_text`). The pair
/// is centered when the text is short and centered; otherwise the text takes
/// the remaining width.
final class BesideView: UIView {
    private let content: UIView
    private let buttons: [UIView]
    private let gap: CGFloat = 10
    private let centered: Bool

    init(content: UIView, buttons: [UIView], centered: Bool) {
        self.content = content
        self.buttons = buttons
        self.centered = centered
        super.init(frame: .zero)
        addSubview(content)
        buttons.forEach(addSubview)
    }

    required init?(coder: NSCoder) { fatalError() }

    private func measure(width: CGFloat) -> (content: CGSize, buttons: [CGSize], total: CGSize) {
        let buttonSizes = buttons.map { $0.sizeThatFits(CGSize(width: width, height: 100)) }
        let buttonsWidth = buttonSizes.reduce(0) { $0 + $1.width } + gap * CGFloat(buttons.count)
        let contentWidth = max(width * 0.4, width - buttonsWidth)
        var content = self.content.sizeThatFits(CGSize(width: contentWidth, height: .greatestFiniteMagnitude))
        content.width = min(ceil(content.width), contentWidth)
        content.height = ceil(content.height)
        let height = max(content.height, buttonSizes.map(\.height).max() ?? 0)
        return (content, buttonSizes, CGSize(width: min(width, content.width + buttonsWidth), height: height))
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize { measure(width: size.width).total }

    override func layoutSubviews() {
        super.layoutSubviews()
        let m = measure(width: bounds.width)
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        var x = centered ? (bounds.width - m.total.width) / 2 : 0
        var frames: [CGRect] = []
        frames.append(CGRect(x: x, y: (m.total.height - m.content.height) / 2, width: m.content.width, height: m.content.height))
        x += m.content.width + gap
        for size in m.buttons {
            // Buttons sit level with the first line of a long text.
            let y = m.content.height > size.height * 3 ? 0 : (m.total.height - size.height) / 2
            frames.append(CGRect(x: x, y: y, width: size.width, height: size.height))
            x += size.width + gap
        }
        for (view, var frame) in zip([content] + buttons, frames) {
            if rtl { frame.origin.x = bounds.width - frame.maxX }
            view.frame = frame
        }
    }
}
