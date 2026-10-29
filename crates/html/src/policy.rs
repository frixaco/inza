//! The allowlist of DECK_DESIGN §6 and the rules for attribute values.
//!
//! The deck validator reports a value that breaks a rule; the sanitizer
//! drops it. Both read the rules here, so they never disagree.

use serde::{Deserialize, Serialize};

/// Allowed HTML elements.
pub const HTML_ELEMENTS: &[&str] = &[
    "p",
    "br",
    "hr",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "div",
    "span",
    "blockquote",
    "pre",
    "code",
    "strong",
    "b",
    "em",
    "i",
    "u",
    "s",
    "ins",
    "del",
    "mark",
    "small",
    "sub",
    "sup",
    "kbd",
    "samp",
    "var",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "table",
    "caption",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
    "a",
    "ruby",
    "rt",
    "rp",
];

/// Allowed MathML elements. Only valid inside `math`.
pub const MATHML_ELEMENTS: &[&str] = &[
    "math",
    "mrow",
    "mi",
    "mn",
    "mo",
    "mtext",
    "mspace",
    "mfrac",
    "msqrt",
    "mroot",
    "msub",
    "msup",
    "msubsup",
    "munder",
    "mover",
    "munderover",
    "mtable",
    "mtr",
    "mtd",
    "mpadded",
    "mphantom",
];

/// Values of `mathvariant`.
pub const MATHVARIANTS: &[&str] = &[
    "normal",
    "bold",
    "italic",
    "bold-italic",
    "double-struck",
    "bold-fraktur",
    "script",
    "bold-script",
    "fraktur",
    "sans-serif",
    "bold-sans-serif",
    "sans-serif-italic",
    "sans-serif-bold-italic",
    "monospace",
    "initial",
    "tailed",
    "looped",
    "stretched",
];

/// Content nested deeper than this many elements is invalid. The sanitizer
/// drops it, which bounds recursion in every later pass.
pub const MAX_DEPTH: usize = 64;

/// The allowed HTML element named `name`, as a static string.
pub fn html_element(name: &str) -> Option<&'static str> {
    HTML_ELEMENTS.iter().copied().find(|n| *n == name)
}

/// The allowed MathML element named `name`, as a static string.
pub fn mathml_element(name: &str) -> Option<&'static str> {
    MATHML_ELEMENTS.iter().copied().find(|n| *n == name)
}

/// A CSS color name allowed in content `style` (§6 Color).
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

    /// The name exactly as the format writes it (lowercase).
    pub fn parse(value: &str) -> Option<ColorName> {
        ColorName::ALL.into_iter().find(|c| c.as_str() == value)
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

/// `dir`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Ltr,
    Rtl,
    Auto,
}

impl Dir {
    pub fn parse(value: &str) -> Option<Dir> {
        match value {
            "ltr" => Some(Dir::Ltr),
            "rtl" => Some(Dir::Rtl),
            "auto" => Some(Dir::Auto),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Dir::Ltr => "ltr",
            Dir::Rtl => "rtl",
            Dir::Auto => "auto",
        }
    }
}

/// `type` on `ol`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListType {
    Decimal,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
}

impl ListType {
    pub fn parse(value: &str) -> Option<ListType> {
        match value {
            "1" => Some(ListType::Decimal),
            "a" => Some(ListType::LowerAlpha),
            "A" => Some(ListType::UpperAlpha),
            "i" => Some(ListType::LowerRoman),
            "I" => Some(ListType::UpperRoman),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ListType::Decimal => "1",
            ListType::LowerAlpha => "a",
            ListType::UpperAlpha => "A",
            ListType::LowerRoman => "i",
            ListType::UpperRoman => "I",
        }
    }
}

/// `scope` on `th` and `td`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Row,
    Col,
    RowGroup,
    ColGroup,
}

impl Scope {
    pub fn parse(value: &str) -> Option<Scope> {
        match value {
            "row" => Some(Scope::Row),
            "col" => Some(Scope::Col),
            "rowgroup" => Some(Scope::RowGroup),
            "colgroup" => Some(Scope::ColGroup),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Row => "row",
            Scope::Col => "col",
            Scope::RowGroup => "rowgroup",
            Scope::ColGroup => "colgroup",
        }
    }
}

/// The range of `colspan`.
pub const COLSPAN: std::ops::RangeInclusive<i64> = 1..=1000;
/// The range of `rowspan` (0: to the end of the row group).
pub const ROWSPAN: std::ops::RangeInclusive<i64> = 0..=65534;

/// An integer attribute value: optional sign and digits, no spaces.
pub fn integer(value: &str) -> Option<i64> {
    let digits = value.strip_prefix(['-', '+']).unwrap_or(value);
    if digits.is_empty() || digits.len() > 18 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// A `data-language` value: one programming language name.
pub fn is_code_language(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+#._-".contains(c))
}

/// A link: an absolute `https:` or `http:` URL with a host, or a `mailto:`
/// URL with an address. No whitespace or control characters.
pub fn is_link(value: &str) -> bool {
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        return rest
            .chars()
            .next()
            .is_some_and(|c| !matches!(c, '/' | '?' | '#' | '@' | ':'));
    }
    lower.strip_prefix("mailto:").is_some_and(|r| !r.is_empty())
}

/// An ID (§5): non-empty, no whitespace, no control characters, no `:`,
/// `{`, or `}`. Returns a short reason when invalid.
pub fn check_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("an ID cannot be empty.".into());
    }
    match id
        .chars()
        .find(|c| c.is_whitespace() || c.is_control() || matches!(c, ':' | '{' | '}'))
    {
        None => Ok(()),
        Some(c) if c.is_whitespace() => Err("IDs cannot contain whitespace.".into()),
        Some(c) if c.is_control() => Err("IDs cannot contain a control character.".into()),
        Some(c) => Err(format!("IDs cannot contain `{c}`.")),
    }
}

/// A well-formed BCP 47 language tag (RFC 5646 syntax). A primary subtag
/// of 4 to 8 letters is reserved or unregistered, so a tag such as
/// `english` is not a usable language.
pub fn is_language_tag(tag: &str) -> bool {
    fn alpha(s: &str) -> bool {
        s.bytes().all(|b| b.is_ascii_alphabetic())
    }
    fn digit(s: &str) -> bool {
        s.bytes().all(|b| b.is_ascii_digit())
    }
    if tag.is_empty() || !tag.is_ascii() {
        return false;
    }
    let subtags: Vec<&str> = tag.split('-').collect();
    if subtags
        .iter()
        .any(|s| s.is_empty() || s.len() > 8 || !s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return false;
    }
    let first = subtags[0];
    if first.eq_ignore_ascii_case("x") {
        return subtags.len() > 1;
    }
    if !(alpha(first) && (2..=3).contains(&first.len())) {
        return false;
    }
    let mut i = 1;
    // Extended language subtags.
    let mut ext = 0;
    while i < subtags.len() && ext < 3 && subtags[i].len() == 3 && alpha(subtags[i]) {
        i += 1;
        ext += 1;
    }
    // Script.
    if i < subtags.len() && subtags[i].len() == 4 && alpha(subtags[i]) {
        i += 1;
    }
    // Region.
    if i < subtags.len()
        && ((subtags[i].len() == 2 && alpha(subtags[i]))
            || (subtags[i].len() == 3 && digit(subtags[i])))
    {
        i += 1;
    }
    // Variants.
    while i < subtags.len() {
        let s = subtags[i];
        if !((5..=8).contains(&s.len()) || (s.len() == 4 && s.as_bytes()[0].is_ascii_digit())) {
            break;
        }
        i += 1;
    }
    // Extensions.
    while i < subtags.len() && subtags[i].len() == 1 && !subtags[i].eq_ignore_ascii_case("x") {
        i += 1;
        let start = i;
        while i < subtags.len() && (2..=8).contains(&subtags[i].len()) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    // Private use.
    if i < subtags.len() && subtags[i].eq_ignore_ascii_case("x") {
        return i + 1 < subtags.len();
    }
    i == subtags.len()
}

/// The colors of a `style` value. Declarations that break the rule are
/// left out: the deck validator reports them, the sanitizer drops them.
pub fn style_colors(value: &str) -> (Option<ColorName>, Option<ColorName>) {
    let mut color = None;
    let mut background = None;
    for declaration in value.split(';') {
        let Some((property, value)) = declaration.split_once(':') else {
            continue;
        };
        let Some(name) = ColorName::parse(value.trim()) else {
            continue;
        };
        match property.trim() {
            "color" if color.is_none() => color = Some(name),
            "background-color" if background.is_none() => background = Some(name),
            _ => {}
        }
    }
    (color, background)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        for ok in [
            "https://a.b/c?d#e",
            "http://x",
            "mailto:a@b.c",
            "HTTPS://A.B",
        ] {
            assert!(is_link(ok), "{ok}");
        }
        for bad in [
            "javascript:alert(1)",
            "java\nscript:x",
            "data:text/html,x",
            "/relative",
            "//example.com",
            "https:///etc",
            "https://",
            "https:// x",
            "ftp://x.y",
            "mailto:",
        ] {
            assert!(!is_link(bad), "{bad}");
        }
    }

    #[test]
    fn integers() {
        assert_eq!(integer("3"), Some(3));
        assert_eq!(integer("-12"), Some(-12));
        assert_eq!(integer("+4"), Some(4));
        for bad in ["", " 3", "3 ", "1e3", "0x10", "-", "99999999999999999999"] {
            assert_eq!(integer(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn language_tags() {
        for ok in [
            "en",
            "ja",
            "pt-BR",
            "zh-Hant-TW",
            "es-419",
            "sl-rozaj",
            "de-CH-1901",
            "en-a-bbb-x-ccc",
            "x-klingon",
            "yue",
        ] {
            assert!(is_language_tag(ok), "{ok}");
        }
        for bad in ["", "english", "en_US", "e", "en--US", "en-a", "日本"] {
            assert!(!is_language_tag(bad), "{bad}");
        }
    }

    #[test]
    fn ids() {
        assert!(check_id("kaishi-0002-私").is_ok());
        for bad in ["", "a b", "a:b", "a{b", "a}b", "a\u{7}b", "a\u{3000}b"] {
            assert!(check_id(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn styles() {
        assert_eq!(style_colors("color: blue"), (Some(ColorName::Blue), None));
        assert_eq!(
            style_colors("background-color:yellow;color:red;"),
            (Some(ColorName::Red), Some(ColorName::Yellow))
        );
        assert_eq!(style_colors("color: #f00; font-size: 9px"), (None, None));
        assert_eq!(
            style_colors("color: red; color: blue"),
            (Some(ColorName::Red), None)
        );
    }
}
