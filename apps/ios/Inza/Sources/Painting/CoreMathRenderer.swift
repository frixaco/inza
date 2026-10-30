// MathML through the core's math engine (inza-math): `math_layout` gives a
// display list of glyph IDs in the bundled STIX Two Math font, rules, and
// fallback text; this view draws it with CoreText, glyph by glyph.

import CoreText
import InzaCardView
import UIKit

/// `inza_math::MathLayout`, decoded from `math_layout` JSON.
struct MathLayout: Decodable {
    var fontSize: CGFloat
    var width: CGFloat
    var ascent: CGFloat
    var descent: CGFloat
    var baseline: CGFloat
    var items: [MathItem]
}

/// `inza_math::MathItem`: serde's external tagging, `{"Glyph": {...}}`.
enum MathItem: Decodable {
    struct Glyph: Decodable { var glyphId: UInt16; var x: CGFloat; var y: CGFloat; var fontSize: CGFloat }
    struct Rule: Decodable { var x: CGFloat; var y: CGFloat; var width: CGFloat; var height: CGFloat }
    struct Text: Decodable {
        var text: String; var x: CGFloat; var y: CGFloat; var width: CGFloat
        var fontSize: CGFloat; var bold: Bool; var italic: Bool
    }

    case glyph(Glyph)
    case rule(Rule)
    case text(Text)
    case unknown

    enum CodingKeys: String, CodingKey { case glyph = "Glyph", rule = "Rule", text = "Text" }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        if let g = try c.decodeIfPresent(Glyph.self, forKey: .glyph) {
            self = .glyph(g)
        } else if let r = try c.decodeIfPresent(Rule.self, forKey: .rule) {
            self = .rule(r)
        } else if let t = try c.decodeIfPresent(Text.self, forKey: .text) {
            self = .text(t)
        } else {
            self = .unknown
        }
    }
}

/// Draws MathML with the core's layout. One shared instance; the painter
/// holds it weakly.
@MainActor
final class CoreMathRenderer: CardMathRenderer {
    static let shared = CoreMathRenderer()

    /// STIX Two Math from `math_font()`, the font the glyph IDs refer to.
    let font: CGFont? = {
        let data = mathFont()
        guard let provider = CGDataProvider(data: data as CFData) else { return nil }
        return CGFont(provider)
    }()

    private var cache: [String: MathLayout] = [:]

    func layout(mathml: String, fontSize: CGFloat) -> MathLayout? {
        let key = "\(fontSize)|\(mathml)"
        if let hit = cache[key] { return hit }
        guard let json = try? mathLayout(mathml: mathml, fontSize: Float(fontSize)),
              let layout = try? Card.decoder().decode(MathLayout.self, from: Data(json.utf8)) else { return nil }
        if cache.count > 256 { cache.removeAll() }
        cache[key] = layout
        return layout
    }

    func view(mathml: String, display: Bool, fontSize: CGFloat, color: UIColor) -> (view: UIView, baselineOffset: CGFloat)? {
        guard let font, let layout = layout(mathml: mathml, fontSize: fontSize) else { return nil }
        let view = MathView(layout: layout, font: font, color: color, mathml: mathml, display: display)
        return (view, ceil(layout.descent))
    }
}

/// One laid-out formula. Block math narrower than its formula scales down
/// to fit the card.
final class MathView: UIView {
    private let layout: MathLayout
    private let font: CGFont
    private let color: UIColor
    private let display: Bool
    private var ctFonts: [CGFloat: CTFont] = [:]

    init(layout: MathLayout, font: CGFont, color: UIColor, mathml: String, display: Bool) {
        self.layout = layout
        self.font = font
        self.color = color
        self.display = display
        super.init(frame: .zero)
        isOpaque = false
        backgroundColor = .clear
        contentMode = .redraw
        isAccessibilityElement = true
        accessibilityTraits = .staticText
        accessibilityLabel = Self.spokenText(mathml)
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: MathView, _: UITraitCollection) in
            view.setNeedsDisplay()
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    /// The formula's height, with the descent rounded the same way as the
    /// attachment's baseline offset.
    private var naturalSize: CGSize {
        CGSize(width: ceil(layout.width), height: ceil(layout.ascent) + ceil(layout.descent))
    }

    /// Display math wider than the line scales down to fit, but not below
    /// this; a wider formula keeps this scale and scrolls (the host view).
    static let minimumScale: CGFloat = 0.6

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let natural = naturalSize
        guard display, size.width > 0, natural.width > size.width else { return natural }
        let scale = max(Self.minimumScale, size.width / natural.width)
        return CGSize(width: max(size.width, ceil(natural.width * scale)), height: ceil(natural.height * scale))
    }

    override func draw(_ rect: CGRect) {
        guard let ctx = UIGraphicsGetCurrentContext() else { return }
        let natural = naturalSize
        let scale = natural.width > 0 ? min(1, bounds.width / natural.width) : 1
        ctx.saveGState()
        ctx.translateBy(x: (bounds.width - natural.width * scale) / 2, y: 0)
        ctx.scaleBy(x: scale, y: scale)
        // The layout's baseline sits at `ascent`; the view's at ceil(ascent).
        ctx.translateBy(x: 0, y: ceil(layout.ascent) - layout.ascent)
        let fill = color.resolvedColor(with: traitCollection).cgColor
        ctx.setFillColor(fill)
        for item in layout.items {
            switch item {
            case let .glyph(g):
                var glyph = CGGlyph(g.glyphId)
                var origin = CGPoint.zero
                ctx.saveGState()
                ctx.translateBy(x: g.x, y: g.y)
                ctx.scaleBy(x: 1, y: -1)
                CTFontDrawGlyphs(ctFont(g.fontSize), &glyph, &origin, 1, ctx)
                ctx.restoreGState()
            case let .rule(r):
                ctx.fill(CGRect(x: r.x, y: r.y, width: r.width, height: r.height))
            case let .text(t):
                drawText(t, in: ctx, color: fill)
            case .unknown:
                break
            }
        }
        ctx.restoreGState()
    }

    private func ctFont(_ size: CGFloat) -> CTFont {
        if let hit = ctFonts[size] { return hit }
        let made = CTFontCreateWithGraphicsFont(font, size, nil, nil)
        ctFonts[size] = made
        return made
    }

    /// Fallback text the math font cannot draw, in a system serif, scaled
    /// horizontally to the advance the layout reserved.
    private func drawText(_ t: MathItem.Text, in ctx: CGContext, color: CGColor) {
        var traits: UIFontDescriptor.SymbolicTraits = []
        if t.bold { traits.insert(.traitBold) }
        if t.italic { traits.insert(.traitItalic) }
        var descriptor = UIFontDescriptor(name: "Times New Roman", size: t.fontSize)
        descriptor = descriptor.withSymbolicTraits(traits) ?? descriptor
        let font = UIFont(descriptor: descriptor, size: t.fontSize)
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: t.text, attributes: [
            .font: font, .foregroundColor: UIColor(cgColor: color),
        ]))
        let natural = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
        let stretch = t.width > 0 && natural > 0 ? max(0.5, min(1.5, t.width / natural)) : 1
        ctx.saveGState()
        ctx.translateBy(x: t.x, y: t.y)
        ctx.scaleBy(x: stretch, y: -1)
        ctx.textPosition = .zero
        CTLineDraw(line, ctx)
        ctx.restoreGState()
    }

    /// The formula's text content, for VoiceOver.
    private static func spokenText(_ mathml: String) -> String {
        mathml.replacingOccurrences(of: "<[^>]+>", with: " ", options: .regularExpression)
            .split(separator: " ").joined(separator: " ")
    }
}
