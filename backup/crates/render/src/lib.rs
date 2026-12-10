//! inza-render: turns note content into a typed card tree.
//!
//! Each native painter (iOS TextKit 2, Android Compose, desktop GPUI) draws
//! the tree, and web builds DOM from it (the tree serializes to JSON).
//! Platforms never parse HTML.
//!
//! - [`render_card`] renders one side of one card per DECK_DESIGN §8.
//! - [`card_variants`] lists a note's cards.
//! - [`sanitize_html`] is the sanitizer as an HTML string, for web.
//! - [`compare_typed`] compares a typed answer with [`TypedSlot::expected`].
//! - [`color_shades`] and [`highlight_color`] give native colors.
//!
//! All HTML is sanitized again here, even though import validated it.

mod build;
mod card;
mod color;
mod highlight;
mod input;
mod tree;
mod typed;

pub use card::{RenderError, RenderOptions, card_variants, render_card};
pub use color::{
    ColorName, ColorScheme, ColorShades, Rgb, color_shades, default_mark_background,
    highlight_color,
};
pub use highlight::{HighlightKind, is_highlightable};
pub use input::{
    Cloze, Content, Hide, Mask, Media, MediaKind, MediaSide, Note, NoteBody, Occlusion,
    OcclusionImage, Part, Point, PromptResponse, Shape,
};
pub use tree::{
    Baseline, Block, BlockAttrs, Card, CellScope, ClozeMark, DefinitionEntry, DefinitionKind, Dir,
    Field, FrontSize, Inline, ListItem, MaskNode, MaskState, MediaPlacement, MediaSlot, NoteType,
    NumberType, OcclusionNode, PartNode, PlayItem, Section, Side, Style, TableCell, TableRow,
    TypedSlot,
};
pub use typed::{DiffKind, DiffSegment, TypedComparison, compare_typed};

/// The expected typed answer of an HTML fragment, such as a cloze answer:
/// its text without tags, `rt` and `rp` left out, whitespace collapsed.
pub fn expected_answer(html: &str) -> String {
    build::expected_answer(&inza_html::parse(html, false))
}

/// The sanitized HTML of a fragment, for web, which renders it in the DOM.
/// With `cloze`, `data-cloze` is kept on spans (the `text` of a cloze note).
pub fn sanitize_html(html: &str, cloze: bool) -> String {
    inza_html::to_html(&inza_html::parse(html, cloze))
}
