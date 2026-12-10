// Type styles and labels (design-system/components.css: `.legend`,
// `.t-meta`, `.t-title`, …), and the badge.

import InzaCardView
import UIKit

/// Type styles, scaled with Dynamic Type.
enum TextStyle {
    case legend, legendInk, meta, title, heading, body, small, num, display

    var font: UIFont {
        let (size, weight): (CGFloat, CGFloat) = switch self {
        case .legend: (13, 500)
        case .legendInk: (13, 600)
        case .meta: (13, 400)
        case .title: (28, 500)
        case .heading: (20, 600)
        case .body: (16, 400)
        case .small: (14, 400)
        case .num: (15, 400)
        case .display: (56, 500)
        }
        let base = self == .num ? CardFonts.mono(size) : CardFonts.ui(size, weight: weight)
        return UIFontMetrics(forTextStyle: .body).scaledFont(for: base)
    }

    var color: UIColor {
        switch self {
        case .legend, .meta, .small: Palette.ink3
        case .body, .num: Palette.ink2
        default: Palette.ink
        }
    }
}

@MainActor
func label(_ text: String?, _ style: TextStyle, lines: Int = 0) -> UILabel {
    let label = UILabel()
    label.text = text
    label.font = style.font
    label.textColor = style.color
    label.numberOfLines = lines
    label.adjustsFontForContentSizeCategory = true
    return label
}

extension UIFont {
    var monospacedDigits: UIFont {
        let d = fontDescriptor.addingAttributes([
            .featureSettings: [[UIFontDescriptor.FeatureKey.type: kNumberSpacingType,
                                UIFontDescriptor.FeatureKey.selector: kMonospacedNumbersSelector]],
        ])
        return UIFont(descriptor: d, size: pointSize)
    }
}

/// `.badge`: a pill. Queue badges carry a dot and a tint.
final class Badge: UILabel {
    enum Tone { case neutral, new, learn, review, warn, suspended }

    /// `dot`: the queue and warn tones carry a dot (`.led`) unless false.
    init(_ text: String, tone: Tone = .neutral, dot: Bool = true) {
        super.init(frame: .zero)
        font = UIFontMetrics(forTextStyle: .footnote).scaledFont(for: CardFonts.ui(13, weight: 500))
        adjustsFontForContentSizeCategory = true
        layer.cornerRadius = 12
        clipsToBounds = true
        set(text, tone: tone, dot: dot)
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (b: Badge, _: UITraitCollection) in
            b.layer.borderColor = Palette.lineStrong.resolvedColor(with: b.traitCollection).cgColor
        }
        setContentHuggingPriority(.required, for: .horizontal)
        setContentCompressionResistancePriority(.required, for: .horizontal)
    }

    required init?(coder: NSCoder) { fatalError() }

    func set(_ text: String, tone: Tone, dot: Bool = true) {
        let ink: UIColor = switch tone {
        case .neutral: Palette.ink2
        case .new: Palette.queueNew
        case .learn: Palette.queueLearn
        case .review: Palette.queueReview
        case .warn: Palette.hardInk
        case .suspended: Palette.ink3
        }
        let fill: UIColor = switch tone {
        case .neutral: Palette.sunk
        case .new: Palette.easy.withAlphaComponent(0.12)
        case .learn: Palette.again.withAlphaComponent(0.12)
        case .review: Palette.good.withAlphaComponent(0.12)
        case .warn: Palette.hard.withAlphaComponent(0.16)
        case .suspended: .clear
        }
        let s = NSMutableAttributedString()
        if dot, [.new, .learn, .review, .warn].contains(tone) {
            s.append(NSAttributedString(string: "● ", attributes: [.font: CardFonts.ui(8), .foregroundColor: ink, .baselineOffset: 1.5]))
        }
        s.append(NSAttributedString(string: text, attributes: [.foregroundColor: ink]))
        attributedText = s
        backgroundColor = fill
        layer.borderWidth = tone == .suspended ? 1 : 0
        layer.borderColor = Palette.lineStrong.resolvedColor(with: traitCollection).cgColor
    }

    override var intrinsicContentSize: CGSize {
        let size = super.intrinsicContentSize
        return CGSize(width: size.width + 18, height: max(24, size.height + 6))
    }

    override func drawText(in rect: CGRect) {
        super.drawText(in: rect.insetBy(dx: 9, dy: 0))
    }
}
