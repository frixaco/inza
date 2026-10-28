// Fonts from design-system/tokens.css, bundled under Resources/Fonts (OFL):
//   --font-ui:   Space Grotesk (variable, wght 300–700)
//   --font-mono: Space Mono
//   --font-card: Zen Kaku Gothic New (Latin and Japanese), then the system
//                cascade for scripts it lacks (Hebrew, Arabic, ...).
// Every size goes through Dynamic Type (UIFontMetrics, body style).

import CoreText
import UIKit

public enum CardFonts {
    nonisolated(unsafe) private static var registered = false
    private static let lock = NSLock()

    /// Registers the bundled fonts for this process. Safe to call often.
    public static func register() {
        lock.lock()
        defer { lock.unlock() }
        guard !registered else { return }
        registered = true
        let urls = Bundle.module.urls(forResourcesWithExtension: "ttf", subdirectory: "Fonts") ?? []
        for url in urls {
            CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil)
        }
    }

    public enum Weight: Sendable {
        case regular, medium, bold
    }

    /// The card font (`--font-card`).
    public static func card(_ size: CGFloat, _ weight: Weight = .regular) -> UIFont {
        register()
        let name = switch weight {
        case .regular: "ZenKakuGothicNew-Regular"
        case .medium: "ZenKakuGothicNew-Medium"
        case .bold: "ZenKakuGothicNew-Bold"
        }
        return UIFont(name: name, size: size) ?? .systemFont(ofSize: size, weight: weight.system)
    }

    /// The UI font (`--font-ui`) at a CSS weight from 300 to 700.
    public static func ui(_ size: CGFloat, weight: CGFloat = 400) -> UIFont {
        register()
        let wght = 0x7767_6874 // 'wght'
        let descriptor = UIFontDescriptor(fontAttributes: [
            .name: "SpaceGrotesk-Light",
            UIFontDescriptor.AttributeName(rawValue: kCTFontVariationAttribute as String): [wght: weight],
        ])
        let font = UIFont(descriptor: descriptor, size: size)
        if font.fontName.hasPrefix("SpaceGrotesk") { return font }
        return .systemFont(ofSize: size, weight: weight >= 600 ? .semibold : weight >= 500 ? .medium : .regular)
    }

    /// The monospaced font (`--font-mono`).
    public static func mono(_ size: CGFloat, bold: Bool = false, italic: Bool = false) -> UIFont {
        register()
        let name = switch (bold, italic) {
        case (false, false): "SpaceMono-Regular"
        case (true, false): "SpaceMono-Bold"
        case (false, true): "SpaceMono-Italic"
        case (true, true): "SpaceMono-BoldItalic"
        }
        return UIFont(name: name, size: size)
            ?? .monospacedSystemFont(ofSize: size, weight: bold ? .bold : .regular)
    }

    /// A design-system size in points, scaled for Dynamic Type.
    public static func scaled(_ points: CGFloat, _ traits: UITraitCollection) -> CGFloat {
        UIFontMetrics(forTextStyle: .body).scaledValue(for: points, compatibleWith: traits)
    }
}

extension CardFonts.Weight {
    var system: UIFont.Weight {
        switch self {
        case .regular: .regular
        case .medium: .medium
        case .bold: .bold
        }
    }
}
