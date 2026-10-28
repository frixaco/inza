//! The seven content color names (DECK_DESIGN §6, "Color") and the shades
//! native painters use for them.
//!
//! Text shades reach at least 4.5:1 contrast on the design system's `--bg`
//! and `--surface`; background shades reach at least 4.5:1 under `--ink`.
//! A test checks both.

use serde::{Deserialize, Serialize};

use crate::highlight::HighlightKind;

/// A CSS color name allowed in content `style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorName {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Gray,
}

impl ColorName {
    pub const ALL: [ColorName; 7] = [
        ColorName::Red,
        ColorName::Orange,
        ColorName::Yellow,
        ColorName::Green,
        ColorName::Blue,
        ColorName::Purple,
        ColorName::Gray,
    ];

    /// Parses a CSS color name, ignoring ASCII case.
    pub fn parse(value: &str) -> Option<ColorName> {
        ColorName::ALL
            .into_iter()
            .find(|name| name.as_str().eq_ignore_ascii_case(value))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ColorName::Red => "red",
            ColorName::Orange => "orange",
            ColorName::Yellow => "yellow",
            ColorName::Green => "green",
            ColorName::Blue => "blue",
            ColorName::Purple => "purple",
            ColorName::Gray => "gray",
        }
    }
}

/// Light or dark mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorScheme {
    Light,
    Dark,
}

/// An sRGB color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    const fn hex(value: u32) -> Rgb {
        Rgb {
            r: (value >> 16) as u8,
            g: (value >> 8) as u8,
            b: value as u8,
        }
    }

    /// `#rrggbb`.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// The shades of one color name in one scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ColorShades {
    /// For `color`: text on the card surface.
    pub text: Rgb,
    /// For `background-color`: a fill under ordinary ink text.
    pub background: Rgb,
}

/// The shades a native painter uses for a color name.
pub fn color_shades(name: ColorName, scheme: ColorScheme) -> ColorShades {
    use ColorName::*;
    use ColorScheme::*;
    let (text, background) = match (scheme, name) {
        (Light, Red) => (0xb3261e, 0xf9d6d2),
        (Light, Orange) => (0xa04100, 0xfbdcc4),
        (Light, Yellow) => (0x7a5a00, 0xf6e7a6),
        (Light, Green) => (0x1d6535, 0xd2ecd9),
        (Light, Blue) => (0x1a55b0, 0xd6e3f8),
        (Light, Purple) => (0x6b3fb0, 0xe6dcf7),
        (Light, Gray) => (0x5f5c56, 0xe2dfd9),
        (Dark, Red) => (0xff8077, 0x5e2320),
        (Dark, Orange) => (0xff9a52, 0x5a3214),
        (Dark, Yellow) => (0xf2c14e, 0x4c3c0c),
        (Dark, Green) => (0x73d394, 0x1e4a2c),
        (Dark, Blue) => (0x82b8ff, 0x1e3a66),
        (Dark, Purple) => (0xc6a6ff, 0x3e2a63),
        (Dark, Gray) => (0xaaa59d, 0x3d3c39),
    };
    ColorShades {
        text: Rgb::hex(text),
        background: Rgb::hex(background),
    }
}

/// The fill of a `mark` without `background-color`.
pub fn default_mark_background(scheme: ColorScheme) -> Rgb {
    color_shades(ColorName::Yellow, scheme).background
}

/// The text color of a code highlight kind. `None` means ordinary ink.
pub fn highlight_color(kind: HighlightKind, scheme: ColorScheme) -> Option<Rgb> {
    kind.color_name()
        .map(|name| color_shades(name, scheme).text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Rgb) -> f64 {
        let channel = |v: u8| {
            let v = v as f64 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }

    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }

    // From design-system/tokens.css.
    const LIGHT_BG: [u32; 2] = [0xefeeea, 0xfbfaf8];
    const DARK_BG: [u32; 2] = [0x171716, 0x222120];
    const LIGHT_INK: u32 = 0x1c1b19;
    const DARK_INK: u32 = 0xeeebe4;

    #[test]
    fn shades_are_readable() {
        for (scheme, grounds, ink) in [
            (ColorScheme::Light, LIGHT_BG, LIGHT_INK),
            (ColorScheme::Dark, DARK_BG, DARK_INK),
        ] {
            for name in ColorName::ALL {
                let shades = color_shades(name, scheme);
                for ground in grounds {
                    let ratio = contrast(shades.text, Rgb::hex(ground));
                    assert!(
                        ratio >= 4.5,
                        "{name:?} {scheme:?} text on {ground:06x}: {ratio:.2}"
                    );
                }
                let ratio = contrast(Rgb::hex(ink), shades.background);
                assert!(
                    ratio >= 4.5,
                    "{name:?} {scheme:?} ink on background: {ratio:.2}"
                );
            }
        }
    }

    #[test]
    fn parse_names() {
        assert_eq!(ColorName::parse("Blue"), Some(ColorName::Blue));
        assert_eq!(ColorName::parse("grey"), None);
        assert_eq!(Rgb::hex(0x1a55b0).to_hex(), "#1a55b0");
    }
}
