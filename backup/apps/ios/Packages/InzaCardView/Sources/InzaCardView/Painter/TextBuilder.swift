// Inline content → NSAttributedString.

import CoreText
import UIKit

/// The text style a block inherits from its section and parents.
struct TextEnv {
    enum Family { case card, mono }

    var size: CGFloat
    var weight: CardFonts.Weight = .regular
    var family: Family = .card
    var color: UIColor = Palette.ink
    /// Line height as a multiple of the font size (CSS `line-height`).
    var lineHeight: CGFloat = 1.45
    var alignment: NSTextAlignment = .natural
    var lang: String?
    var dir: Dir?
    var italic = false
    /// False in table cells: their text is drawn by a `CardLabelView`
    /// (unless it has a link or an inline view), which cannot be selected.
    var selectable = true

    func with(_ attrs: BlockAttrs) -> TextEnv {
        var env = self
        if let lang = attrs.lang { env.lang = lang }
        if let dir = attrs.dir { env.dir = dir }
        return env
    }

    func baseFont(size: CGFloat? = nil, weight: CardFonts.Weight? = nil) -> UIFont {
        let size = size ?? self.size
        let weight = weight ?? self.weight
        switch family {
        case .card: return CardFonts.card(size, weight)
        case .mono: return CardFonts.mono(size, bold: weight == .bold, italic: italic)
        }
    }
}

/// Creates the views inline content needs (typed-answer fields, math).
@MainActor
protocol InlineViewFactory: AnyObject {
    func inputAttachment(slot: UInt32, placeholder: String?, font: UIFont) -> NSTextAttachment
    func mathAttachment(mathml: String, font: UIFont, color: UIColor) -> NSTextAttachment?
}

@MainActor
struct TextBuilder {
    let env: TextEnv
    let traits: UITraitCollection
    weak var factory: InlineViewFactory?

    /// A paragraph of inlines, with the paragraph style of `env`.
    /// `spacingBefore`: the space above it when it follows another
    /// paragraph in the same text.
    func paragraph(_ inlines: [Inline], trimTrailingNewline: Bool = false, spacingBefore: CGFloat = 0) -> NSAttributedString {
        let out = NSMutableAttributedString()
        append(inlines, to: out)
        if trimTrailingNewline, out.string.hasSuffix("\n") {
            out.deleteCharacters(in: NSRange(location: out.length - 1, length: 1))
        }
        // Ruby draws above its line; leave room for it between lines.
        let headroom = Self.rubyHeadroom(out)
        let style = paragraphStyle(extraLineSpacing: headroom, spacingBefore: spacingBefore)
        out.addAttribute(.paragraphStyle, value: style, range: NSRange(location: 0, length: out.length))
        if let lang = env.lang {
            out.addAttribute(languageKey, value: lang, range: NSRange(location: 0, length: out.length))
            // An inner `lang` wins: re-apply run languages.
            reapplyRunLanguages(out)
        }
        return out
    }

    /// Plain text in the env style (markers, labels inside the card).
    func plain(_ text: String, color: UIColor? = nil) -> NSAttributedString {
        let out = NSMutableAttributedString(string: text, attributes: [
            .font: env.baseFont(),
            .foregroundColor: color ?? env.color,
        ])
        out.addAttribute(.paragraphStyle, value: paragraphStyle(), range: NSRange(location: 0, length: out.length))
        return out
    }

    static let rubyKey = NSAttributedString.Key(kCTRubyAnnotationAttributeName as String)

    /// The space ruby needs above a line: half the largest ruby base size,
    /// or 0 when the text has no ruby.
    static func rubyHeadroom(_ text: NSAttributedString) -> CGFloat {
        var headroom: CGFloat = 0
        text.enumerateAttribute(rubyKey, in: NSRange(location: 0, length: text.length)) { value, range, _ in
            guard value != nil, let font = text.attribute(.font, at: range.location, effectiveRange: nil) as? UIFont else { return }
            headroom = max(headroom, ceil(font.pointSize * 0.5))
        }
        return headroom
    }

    func paragraphStyle(extraLineSpacing: CGFloat = 0, spacingBefore: CGFloat = 0) -> NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.alignment = env.alignment
        style.paragraphSpacingBefore = spacingBefore
        let font = env.baseFont()
        // CSS line-height as a minimum line height: the extra space sits in
        // the line, so ruby above the glyphs stays inside its line fragment.
        style.minimumLineHeight = max(font.lineHeight, env.size * env.lineHeight) + extraLineSpacing
        switch env.dir {
        case .rtl: style.baseWritingDirection = .rightToLeft
        case .ltr: style.baseWritingDirection = .leftToRight
        case .auto, nil: style.baseWritingDirection = .natural
        }
        if env.family == .mono { style.lineBreakMode = .byClipping }
        return style
    }

    private let languageKey = NSAttributedString.Key(kCTLanguageAttributeName as String)
    private static let runLanguageKey = NSAttributedString.Key("InzaRunLanguage")

    private func reapplyRunLanguages(_ out: NSMutableAttributedString) {
        out.enumerateAttribute(Self.runLanguageKey, in: NSRange(location: 0, length: out.length)) { value, range, _ in
            if let lang = value as? String { out.addAttribute(languageKey, value: lang, range: range) }
        }
    }

    func append(_ inlines: [Inline], to out: NSMutableAttributedString) {
        for inline in inlines {
            switch inline {
            case let .text(text, style):
                out.append(NSAttributedString(string: text, attributes: attributes(style)))
            case .lineBreak:
                // U+2028 breaks the line inside one paragraph, like `br`.
                out.append(NSAttributedString(string: "\u{2028}", attributes: attributes(Style())))
            case let .ruby(base, annotation):
                appendRuby(base: base, annotation: annotation, to: out)
            case let .math(mathml, style):
                appendMath(mathml, style: style, to: out)
            case let .clozeHole(_, text, _):
                var attrs = attributes(Style())
                attrs[.font] = env.baseFont(weight: .bold)
                attrs[.foregroundColor] = Palette.orangeInk
                out.append(NSAttributedString(string: text, attributes: attrs))
            case let .input(slot, _, placeholder):
                if let factory {
                    let attachment = factory.inputAttachment(slot: slot, placeholder: placeholder, font: env.baseFont())
                    let piece = NSMutableAttributedString(attachment: attachment)
                    piece.addAttributes(attributes(Style()), range: NSRange(location: 0, length: piece.length))
                    out.append(piece)
                } else {
                    out.append(NSAttributedString(string: "[ \(placeholder ?? "…") ]", attributes: attributes(Style())))
                }
            case let .unknown(type):
                out.append(NSAttributedString(string: "[\(type)]", attributes: attributes(Style())))
            }
        }
    }

    private func appendRuby(base: [Inline], annotation: [Inline], to out: NSMutableAttributedString) {
        let baseText = NSMutableAttributedString()
        append(base, to: baseText)
        let reading = annotation.map(Self.plainText).joined()
        guard baseText.length > 0, !reading.isEmpty else {
            out.append(baseText)
            return
        }
        // CTRubyAnnotation cannot sit on a view (a typed-answer field or
        // hosted math): show the reading after it instead, small.
        let baseIsView = base.contains {
            switch $0 { case .input, .math: true; default: false }
        }
        if baseIsView {
            out.append(baseText)
            var attrs = attributes(Style())
            attrs[.font] = env.baseFont(size: env.size * 0.5)
            attrs[.foregroundColor] = Palette.ink2
            out.append(NSAttributedString(string: "(\(reading))", attributes: attrs))
            return
        }
        // The annotation's own style (a shown cloze answer, a color) colors
        // the reading. Ruby is 32% of the base size with ink-2 (components.css `rt`).
        var annotationColor = Palette.ink2
        if case let .text(_, style)? = annotation.first {
            annotationColor = (attributes(style)[.foregroundColor] as? UIColor) ?? annotationColor
            if style == Style() { annotationColor = Palette.ink2 }
        }
        let rubyAttributes: [CFString: Any] = [
            // components.css `rt`: 0.32em, kept at least 10pt to stay legible.
            kCTRubyAnnotationSizeFactorAttributeName: max(0.32, 10 / env.size),
            kCTForegroundColorAttributeName: annotationColor.resolvedColor(with: traits).cgColor,
        ]
        let ruby = CTRubyAnnotationCreateWithAttributes(
            .center, .auto, .before, reading as CFString, rubyAttributes as CFDictionary)
        baseText.addAttribute(
            NSAttributedString.Key(kCTRubyAnnotationAttributeName as String), value: ruby,
            range: NSRange(location: 0, length: baseText.length))
        out.append(baseText)
    }

    private func appendMath(_ mathml: String, style: Style, to out: NSMutableAttributedString) {
        let attrs = attributes(style)
        let color = (attrs[.foregroundColor] as? UIColor) ?? env.color
        if let attachment = factory?.mathAttachment(mathml: mathml, font: env.baseFont(), color: color) {
            out.append(NSAttributedString(attachment: attachment))
            return
        }
        // Placeholder until the math engine is wired in: the MathML source,
        // small and monospaced on a sunk ground.
        var placeholder = attrs
        placeholder[.font] = CardFonts.mono(env.size * 0.55)
        placeholder[.foregroundColor] = Palette.ink3
        placeholder[.backgroundColor] = Palette.sunk
        out.append(NSAttributedString(string: mathml, attributes: placeholder))
    }

    static func plainText(_ inline: Inline) -> String {
        switch inline {
        case let .text(text, _): text
        case .lineBreak: "\n"
        case let .ruby(base, _): base.map(plainText).joined()
        case let .math(mathml, _): mathml
        case let .clozeHole(_, text, _): text
        case .input, .unknown: ""
        }
    }

    /// The attributes of a run with this style.
    func attributes(_ style: Style) -> [NSAttributedString.Key: Any] {
        var attrs: [NSAttributedString.Key: Any] = [:]
        var size = env.size
        if style.small { size *= 0.8 }
        let shifted = style.baseline != .normal
        if shifted { size *= 0.75 }
        let monoRun = style.code || style.kbd || style.samp
        if monoRun && env.family != .mono { size *= 0.88 }
        let bold = style.bold || style.cloze?.active == true || style.kbd
        let italic = style.italic || style.var
        let weight: CardFonts.Weight = bold ? .bold : env.weight
        let font: UIFont
        if monoRun || env.family == .mono {
            font = CardFonts.mono(size, bold: bold, italic: italic || env.italic)
        } else {
            font = CardFonts.card(size, weight)
            // Zen Kaku Gothic New has no italic; slant it, as browsers do.
            if italic || env.italic { attrs[.obliqueness] = 0.18 }
        }
        attrs[.font] = font
        switch style.baseline {
        case .super: attrs[.baselineOffset] = env.size * 0.35
        case .sub: attrs[.baselineOffset] = -env.size * 0.15
        case .normal: break
        }

        var color = env.color
        if let kind = style.highlight, let highlight = ContentColor.highlight(kind) { color = highlight }
        if let name = style.color { color = ContentColor.text(name) }
        if style.cloze?.active == true { color = Palette.orangeInk }
        attrs[.foregroundColor] = color

        if let name = style.background {
            attrs[.backgroundColor] = ContentColor.background(name)
        } else if style.mark {
            attrs[.backgroundColor] = ContentColor.defaultMark
        } else if monoRun && env.family != .mono {
            attrs[.backgroundColor] = Palette.sunk
        }

        if style.underline || style.inserted {
            attrs[.underlineStyle] = NSUnderlineStyle.single.rawValue
        }
        if style.strike || style.deleted {
            attrs[.strikethroughStyle] = NSUnderlineStyle.single.rawValue
        }
        if let link = style.link, let url = URL(string: link) {
            attrs[.link] = url
        }
        if let lang = style.lang {
            attrs[Self.runLanguageKey] = lang
            attrs[languageKey] = lang
        }
        switch style.dir {
        case .rtl:
            attrs[.writingDirection] = [NSWritingDirection.rightToLeft.rawValue | NSWritingDirectionFormatType.embedding.rawValue]
        case .ltr:
            attrs[.writingDirection] = [NSWritingDirection.leftToRight.rawValue | NSWritingDirectionFormatType.embedding.rawValue]
        case .auto, nil:
            break
        }
        return attrs
    }
}
