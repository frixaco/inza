// Colors from design-system/tokens.css (light-dark pairs) and the content
// color shades from crates/render/src/color.rs (`color_shades`). The app
// uses these tokens too; nothing else defines a color.

import UIKit

extension UIColor {
    public convenience init(hex: UInt32, alpha: CGFloat = 1) {
        self.init(
            red: CGFloat((hex >> 16) & 0xff) / 255,
            green: CGFloat((hex >> 8) & 0xff) / 255,
            blue: CGFloat(hex & 0xff) / 255,
            alpha: alpha)
    }

    /// A color that follows light and dark mode, like CSS `light-dark()`.
    static func lightDark(_ light: UInt32, _ dark: UInt32) -> UIColor {
        UIColor { $0.userInterfaceStyle == .dark ? UIColor(hex: dark) : UIColor(hex: light) }
    }
}

/// Design tokens (design-system/tokens.css).
public enum Palette {
    // Neutrals.
    public static let bg = UIColor.lightDark(0xefeeea, 0x171716)
    public static let surface = UIColor.lightDark(0xfbfaf8, 0x222120)
    public static let sunk = UIColor.lightDark(0xe7e5e0, 0x121211)
    public static let hover = UIColor.lightDark(0xe9e7e2, 0x2c2b29)
    public static let line = UIColor.lightDark(0xdedbd5, 0x2f2e2c)
    public static let lineStrong = UIColor.lightDark(0xcdc9c1, 0x45443f)
    public static let ink = UIColor.lightDark(0x1c1b19, 0xeeebe4)
    public static let ink2 = UIColor.lightDark(0x45433e, 0xc2beb6)
    public static let ink3 = UIColor.lightDark(0x5f5c56, 0x9a968e)
    /// `--shadow`: 0 1px 2px, #1c1b19 at 8% in light, black at 40% in dark.
    public static let shadow = UIColor { $0.userInterfaceStyle == .dark
        ? UIColor(white: 0, alpha: 0x66 / 255.0) : UIColor(hex: 0x1c1b19, alpha: 0x14 / 255.0) }
    public static let scrim = UIColor { $0.userInterfaceStyle == .dark
        ? UIColor(white: 0, alpha: 0xa6 / 255.0) : UIColor(hex: 0x1c1b19, alpha: 0x66 / 255.0) }

    // Accent: brand, focus, today. Never a surface.
    public static let orange = UIColor(hex: 0xff5a00)
    public static let orangeInk = UIColor.lightDark(0x953200, 0xff7a33)
    public static let focus = UIColor.lightDark(0xd14800, 0xff7a33)

    // Grades: fills, pressed shades, text on the fills, and text-safe inks.
    public static let again = UIColor.lightDark(0xc1272d, 0xc62f33)
    public static let hard = UIColor.lightDark(0xf2b630, 0xe9ad27)
    public static let good = UIColor.lightDark(0x2c7a45, 0x2f7f49)
    public static let easy = UIColor.lightDark(0x1d5fc4, 0x2563c9)
    public static let againPress = UIColor.lightDark(0xa01f24, 0xa82529)
    public static let hardPress = UIColor.lightDark(0xdba224, 0xcf9719)
    public static let goodPress = UIColor.lightDark(0x21613a, 0x23663a)
    public static let easyPress = UIColor.lightDark(0x174fa6, 0x1d52ab)
    public static let onAgain = UIColor.white
    public static let onHard = UIColor(hex: 0x1c1b19)
    public static let onGood = UIColor.white
    public static let onEasy = UIColor.white
    public static let againInk = UIColor.lightDark(0xa81f24, 0xff8077)
    public static let hardInk = UIColor.lightDark(0x7a4f00, 0xf2c14e)
    public static let goodInk = UIColor.lightDark(0x1d6535, 0x73d394)
    public static let easyInk = UIColor.lightDark(0x1a55b0, 0x82b8ff)

    // Queues: new = easy ink, learning = again ink, review = good ink.
    public static let queueNew = easyInk
    public static let queueLearn = againInk
    public static let queueReview = goodInk

    // Heat: quantity, so monochrome.
    public static let heat0 = sunk
    public static let heat1 = UIColor.lightDark(0xcfcbc3, 0x3a3936)
    public static let heat2 = UIColor.lightDark(0xa19d94, 0x615f59)
    public static let heat3 = UIColor.lightDark(0x6c6861, 0x9a968e)
    public static let heat4 = UIColor.lightDark(0x1c1b19, 0xeeebe4)
}

/// Radii, control heights and the type scale (tokens.css).
public enum Metrics {
    public static let radiusKbd: CGFloat = 4
    public static let radiusRow: CGFloat = 8
    public static let radiusControl: CGFloat = 10
    public static let radiusCard: CGFloat = 14

    public static let heightSmall: CGFloat = 36
    public static let heightMedium: CGFloat = 44
    public static let heightLarge: CGFloat = 52
    public static let heightAnswerBar: CGFloat = 60
    public static let heightGrade: CGFloat = 56
}

/// Content color shades, mirrored from `color_shades` in
/// crates/render/src/color.rs. Keep the two tables equal.
public enum ContentColor {
    // (light text, light background, dark text, dark background)
    static func hex(_ name: ColorName) -> (UInt32, UInt32, UInt32, UInt32) {
        switch name {
        case .red: (0xb3261e, 0xf9d6d2, 0xff8077, 0x5e2320)
        case .orange: (0xa04100, 0xfbdcc4, 0xff9a52, 0x5a3214)
        case .yellow: (0x7a5a00, 0xf6e7a6, 0xf2c14e, 0x4c3c0c)
        case .green: (0x1d6535, 0xd2ecd9, 0x73d394, 0x1e4a2c)
        case .blue: (0x1a55b0, 0xd6e3f8, 0x82b8ff, 0x1e3a66)
        case .purple: (0x6b3fb0, 0xe6dcf7, 0xc6a6ff, 0x3e2a63)
        case .gray: (0x5f5c56, 0xe2dfd9, 0xaaa59d, 0x3d3c39)
        }
    }

    /// For `color`: text on the card surface.
    public static func text(_ name: ColorName) -> UIColor {
        let h = hex(name)
        return .lightDark(h.0, h.2)
    }

    /// For `background-color`: a fill under ordinary ink text.
    public static func background(_ name: ColorName) -> UIColor {
        let h = hex(name)
        return .lightDark(h.1, h.3)
    }

    /// The fill of a `mark` without `background-color` (`default_mark_background`).
    public static var defaultMark: UIColor { background(.yellow) }

    /// The text color of a code highlight kind (`highlight_color`); nil is ink.
    public static func highlight(_ kind: HighlightKind) -> UIColor? {
        kind.colorName.map(text)
    }
}
