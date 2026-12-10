//! inza-math: Inza's MathML layout engine.
//!
//! [`layout`] takes a sanitized MathML string (the allowlist in
//! `DECK_DESIGN.md` §6) and returns a [`MathLayout`]: a display list of
//! positioned glyphs from the bundled OpenType MATH font, rules (fraction bars,
//! radical overbars), and fallback text runs for characters the math font does
//! not have. Each native painter only draws this list, so the same math looks
//! the same on every platform.
//!
//! Coordinates are in the requested font size units (for example points or
//! pixels), with the origin at the top-left corner of the formula box and y
//! growing downwards. The baseline is at `y = ascent`.
//!
//! Painters draw [`MathItem::Glyph`] with the outlines of the bundled font
//! ([`font_data`]), scaled by `font_size / units_per_em`, with the glyph origin
//! at `(x, y)` on the baseline.

mod font;
mod layout;
mod opdict;
mod parse;
pub mod svg;
mod variant;

use serde::{Deserialize, Serialize};

/// Family name of the bundled math font.
pub const FONT_FAMILY: &str = "STIX Two Math";

/// The bundled OpenType MATH font (STIX Two Math, SIL Open Font License 1.1).
/// Painters load this font to draw [`MathItem::Glyph`] items by glyph ID.
pub fn font_data() -> &'static [u8] {
    font::FONT_DATA
}

/// Units per em of the bundled font.
pub fn units_per_em() -> u16 {
    font::font().upem as u16
}

/// Whether the formula is a block (`display="block"`) or inline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MathDisplay {
    Inline,
    Block,
}

/// The laid-out formula.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MathLayout {
    /// Font size the layout was computed for.
    pub font_size: f32,
    pub display: MathDisplay,
    /// Advance width of the formula box.
    pub width: f32,
    /// Height of the box above the baseline.
    pub ascent: f32,
    /// Depth of the box below the baseline.
    pub descent: f32,
    /// y of the baseline from the top of the box (equal to `ascent`).
    pub baseline: f32,
    /// Items to draw, in painting order.
    pub items: Vec<MathItem>,
}

/// One thing to draw.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MathItem {
    Glyph(GlyphItem),
    Rule(RuleItem),
    Text(TextItem),
}

/// A glyph of the bundled math font. `(x, y)` is the glyph origin on its
/// baseline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlyphItem {
    pub glyph_id: u16,
    pub x: f32,
    pub y: f32,
    /// Font size to draw the glyph at (smaller in scripts).
    pub font_size: f32,
}

/// A filled rectangle: fraction bars and radical overbars. `(x, y)` is the
/// top-left corner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuleItem {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Text the math font cannot draw. The painter draws it with a system font.
/// `(x, y)` is the start of the run on its baseline. `width` is the advance
/// the layout reserved; it is an estimate, so a painter may scale the run
/// horizontally to fit it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextItem {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
}

/// Why the input could not be laid out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MathError {
    /// The input is not well-formed XML. `offset` is a byte offset.
    Parse { message: String, offset: u32 },
    /// The element tree is nested deeper than the engine supports.
    TooDeep,
    /// The root element is not `math`.
    NotMath,
}

impl std::fmt::Display for MathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MathError::Parse { message, offset } => {
                write!(f, "MathML parse error at byte {offset}: {message}")
            }
            MathError::TooDeep => write!(f, "MathML is nested too deeply"),
            MathError::NotMath => write!(f, "the root element must be <math>"),
        }
    }
}

impl std::error::Error for MathError {}

/// Lays out a `<math>` element at `font_size` (any unit; the output uses the
/// same unit).
pub fn layout(mathml: &str, font_size: f32) -> Result<MathLayout, MathError> {
    let root = parse::parse(mathml)?;
    if root.kind != parse::Kind::Math {
        return Err(MathError::NotMath);
    }
    let font_size = if font_size.is_finite() && font_size > 0.0 {
        font_size.min(1.0e4)
    } else {
        16.0
    };
    Ok(layout::layout_root(&root, font_size))
}
