//! `mathvariant`: maps characters to the Unicode Mathematical Alphanumeric
//! Symbols block (U+1D400–U+1D7FF) and the Letterlike Symbols that fill its
//! holes.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Variant {
    Normal,
    Bold,
    Italic,
    BoldItalic,
    DoubleStruck,
    BoldFraktur,
    Script,
    BoldScript,
    Fraktur,
    SansSerif,
    BoldSansSerif,
    SansSerifItalic,
    SansSerifBoldItalic,
    Monospace,
}

impl Variant {
    pub(crate) fn parse(s: &str) -> Option<Variant> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "normal" => Variant::Normal,
            "bold" => Variant::Bold,
            "italic" => Variant::Italic,
            "bold-italic" => Variant::BoldItalic,
            "double-struck" => Variant::DoubleStruck,
            "bold-fraktur" => Variant::BoldFraktur,
            "script" => Variant::Script,
            "bold-script" => Variant::BoldScript,
            "fraktur" => Variant::Fraktur,
            "sans-serif" => Variant::SansSerif,
            "bold-sans-serif" => Variant::BoldSansSerif,
            "sans-serif-italic" => Variant::SansSerifItalic,
            "sans-serif-bold-italic" => Variant::SansSerifBoldItalic,
            "monospace" => Variant::Monospace,
            _ => return None,
        })
    }

    pub(crate) fn is_bold(self) -> bool {
        matches!(
            self,
            Variant::Bold
                | Variant::BoldItalic
                | Variant::BoldFraktur
                | Variant::BoldScript
                | Variant::BoldSansSerif
                | Variant::SansSerifBoldItalic
        )
    }

    pub(crate) fn is_italic(self) -> bool {
        matches!(
            self,
            Variant::Italic
                | Variant::BoldItalic
                | Variant::SansSerifItalic
                | Variant::SansSerifBoldItalic
        )
    }

    /// Start of the 52-letter Latin block (A–Z then a–z).
    fn latin(self) -> Option<u32> {
        Some(match self {
            Variant::Normal => return None,
            Variant::Bold => 0x1D400,
            Variant::Italic => 0x1D434,
            Variant::BoldItalic => 0x1D468,
            Variant::Script => 0x1D49C,
            Variant::BoldScript => 0x1D4D0,
            Variant::Fraktur => 0x1D504,
            Variant::DoubleStruck => 0x1D538,
            Variant::BoldFraktur => 0x1D56C,
            Variant::SansSerif => 0x1D5A0,
            Variant::BoldSansSerif => 0x1D5D4,
            Variant::SansSerifItalic => 0x1D608,
            Variant::SansSerifBoldItalic => 0x1D63C,
            Variant::Monospace => 0x1D670,
        })
    }

    /// Start of the 58-symbol Greek block.
    fn greek(self) -> Option<u32> {
        Some(match self {
            Variant::Bold => 0x1D6A8,
            Variant::Italic => 0x1D6E2,
            Variant::BoldItalic => 0x1D71C,
            Variant::BoldSansSerif => 0x1D756,
            Variant::SansSerifBoldItalic => 0x1D790,
            _ => return None,
        })
    }

    /// Start of the 10-digit block.
    fn digits(self) -> Option<u32> {
        Some(match self {
            Variant::Bold => 0x1D7CE,
            Variant::DoubleStruck => 0x1D7D8,
            Variant::SansSerif => 0x1D7E2,
            Variant::BoldSansSerif => 0x1D7EC,
            Variant::Monospace => 0x1D7F6,
            _ => return None,
        })
    }

    /// Letterlike Symbols used instead of reserved code points.
    fn hole(self, c: char) -> Option<char> {
        Some(match (self, c) {
            (Variant::Italic, 'h') => '\u{210E}',
            (Variant::Script, 'B') => '\u{212C}',
            (Variant::Script, 'E') => '\u{2130}',
            (Variant::Script, 'F') => '\u{2131}',
            (Variant::Script, 'H') => '\u{210B}',
            (Variant::Script, 'I') => '\u{2110}',
            (Variant::Script, 'L') => '\u{2112}',
            (Variant::Script, 'M') => '\u{2133}',
            (Variant::Script, 'R') => '\u{211B}',
            (Variant::Script, 'e') => '\u{212F}',
            (Variant::Script, 'g') => '\u{210A}',
            (Variant::Script, 'o') => '\u{2134}',
            (Variant::Fraktur, 'C') => '\u{212D}',
            (Variant::Fraktur, 'H') => '\u{210C}',
            (Variant::Fraktur, 'I') => '\u{2111}',
            (Variant::Fraktur, 'R') => '\u{211C}',
            (Variant::Fraktur, 'Z') => '\u{2128}',
            (Variant::DoubleStruck, 'C') => '\u{2102}',
            (Variant::DoubleStruck, 'H') => '\u{210D}',
            (Variant::DoubleStruck, 'N') => '\u{2115}',
            (Variant::DoubleStruck, 'P') => '\u{2119}',
            (Variant::DoubleStruck, 'Q') => '\u{211A}',
            (Variant::DoubleStruck, 'R') => '\u{211D}',
            (Variant::DoubleStruck, 'Z') => '\u{2124}',
            (Variant::Italic, '\u{131}') => '\u{1D6A4}',
            (Variant::Italic, '\u{237}') => '\u{1D6A5}',
            _ => return None,
        })
    }

    pub(crate) fn map(self, c: char) -> char {
        if let Some(h) = self.hole(c) {
            return h;
        }
        let u = c as u32;
        let mapped = match c {
            'A'..='Z' => self.latin().map(|b| b + (u - 'A' as u32)),
            'a'..='z' => self.latin().map(|b| b + 26 + (u - 'a' as u32)),
            '0'..='9' => self.digits().map(|b| b + (u - '0' as u32)),
            _ => greek_index(c).and_then(|i| self.greek().map(|b| b + i)),
        };
        mapped.and_then(char::from_u32).unwrap_or(c)
    }
}

/// Index of a character in the 58-symbol Greek layout of the math block.
fn greek_index(c: char) -> Option<u32> {
    let u = c as u32;
    Some(match c {
        // U+03A2 is unassigned; the math block puts ϴ there.
        '\u{391}'..='\u{3A1}' | '\u{3A3}'..='\u{3A9}' => u - 0x391,
        '\u{3F4}' => 17,
        '\u{2207}' => 25,
        '\u{3B1}'..='\u{3C9}' => 26 + (u - 0x3B1),
        '\u{2202}' => 51,
        '\u{3F5}' => 52,
        '\u{3D1}' => 53,
        '\u{3F0}' => 54,
        '\u{3D5}' => 55,
        '\u{3F1}' => 56,
        '\u{3D6}' => 57,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_letters_digits_greek_and_holes() {
        assert_eq!(Variant::Italic.map('x'), '\u{1D465}');
        assert_eq!(Variant::Italic.map('h'), '\u{210E}');
        assert_eq!(Variant::Bold.map('A'), '\u{1D400}');
        assert_eq!(Variant::DoubleStruck.map('R'), '\u{211D}');
        assert_eq!(Variant::DoubleStruck.map('1'), '\u{1D7D9}');
        assert_eq!(Variant::Fraktur.map('g'), '\u{1D524}');
        assert_eq!(Variant::Script.map('L'), '\u{2112}');
        assert_eq!(Variant::Italic.map('α'), '\u{1D6FC}');
        assert_eq!(Variant::Italic.map('Ω'), '\u{1D6FA}');
        assert_eq!(Variant::Bold.map('ϖ'), '\u{1D6E1}');
        assert_eq!(Variant::Monospace.map('z'), '\u{1D6A3}');
        assert_eq!(Variant::Script.map('α'), 'α');
        assert_eq!(Variant::Normal.map('x'), 'x');
    }
}
