//! The card tree: the typed output every painter draws.
//!
//! All types are plain structs and enums with owned data, so they map to
//! UniFFI records and enums, and serialize to JSON for web.

use serde::{Deserialize, Serialize};

use crate::color::ColorName;
use crate::highlight::HighlightKind;
use crate::input::{Hide, MediaKind, Shape};

/// Before or after the reveal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Front,
    Back,
}

/// The note type a card comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteType {
    PromptResponse,
    Cloze,
    Occlusion,
}

/// One side of one card, in display order:
/// `front` → `note_media` → `answer` → `personal` (DECK_DESIGN §8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub note_type: NoteType,
    /// The variant ID: `""`, `reverse`, a cloze ID, or a mask ID.
    pub variant: String,
    pub side: Side,
    /// The note language (inherited from the deck when the note has none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// How large to draw the front content. See [`FrontSize`] for the rule.
    /// Absent in JSON means `normal`.
    #[serde(default, skip_serializing_if = "FrontSize::is_normal")]
    pub front_size: FrontSize,
    /// The front area. On the back it stays visible above the answer.
    pub front: Vec<Section>,
    /// Visible note-level media, as one row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_media: Vec<MediaSlot>,
    /// The answer area. Empty on the front.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answer: Vec<Section>,
    /// The learner's `personal` field. Empty on the front.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub personal: Vec<PartNode>,
    /// The typed-answer slots of this card, with their expected answers.
    /// Inputs on the front and results on the back refer to them by `slot`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub typed: Vec<TypedSlot>,
    /// Audio and video to play automatically, in content order. On the front:
    /// the media visible on the front. On the back: the media that became
    /// visible on the reveal. The replay control plays this list again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub autoplay: Vec<PlayItem>,
}

/// The size role of a card's front content, decided in Rust so every
/// painter sizes the same card the same way. The back uses the role of the
/// front, so the front does not jump on the reveal.
///
/// The rule looks at the front's content sections (`prompt`, `reverse`, or
/// the cloze `text`; the collapsed hint and typed inputs do not count) as
/// they render on the front:
///
/// - `word`: not a cloze or occlusion card; exactly one part with text,
///   no label, one paragraph with only text, ruby, and inline math (no line
///   break, no input); the text (ruby bases only, whitespace collapsed) has
///   at most 2 words and at most 16 characters, and does not end in
///   sentence punctuation (`.` `!` `?` `。` `！` `？`). Examples: `私`,
///   `table`, `der Tisch`.
/// - `sentence`: not an occlusion card; the same shape as `word` (cloze
///   holes and inputs allowed), at most 80 characters. Examples: `What is
///   the chemical symbol for oxygen?`, `私[…]アンです。`.
/// - `normal`: everything else (several parts or blocks, lists, tables,
///   code, headings, block math, media-only fronts, occlusion).
///
/// Media of the part (such as a play button beside the word) does not
/// change the role. Characters are Unicode scalar values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrontSize {
    /// One word or a short term: drawn large.
    Word,
    /// One short sentence: drawn somewhat larger than body text.
    Sentence,
    /// Body text size.
    #[default]
    Normal,
}

impl FrontSize {
    pub fn is_normal(&self) -> bool {
        *self == FrontSize::Normal
    }
}

/// A content field of a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Prompt,
    Answer,
    Hint,
    Reverse,
    Text,
    Extra,
    MaskAnswer,
}

/// One area of a card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Section {
    /// A content field. `collapsed` sections (the hint) stay closed until the
    /// learner opens them.
    Content {
        field: Field,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        collapsed: bool,
        parts: Vec<PartNode>,
    },
    /// An occlusion image with its masks.
    Occlusion { occlusion: OcclusionNode },
    /// A text input for a whole-field typed answer (`prompt_response`).
    TypedInput { slot: u32 },
    /// After the reveal: the comparison for each slot, where the inputs were.
    TypedResults { slots: Vec<u32> },
}

/// One part of a content field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartNode {
    /// Stable path of the part in the note, such as `answer[2]`.
    pub key: String,
    /// The small heading for the part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The resolved language: the part's, else the note's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// The base direction of the part, from its resolved language: `rtl`
    /// for a right-to-left script (Arabic, Hebrew, Persian, Urdu, ... or an
    /// `Arab`/`Hebr`/... script subtag), `ltr` for any other language.
    /// Absent when the part has no language: the painter uses the first
    /// strong character. A `dir` attribute inside the HTML still overrides
    /// it for its element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<Dir>,
    /// Empty for a media-only part.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<Block>,
    /// Visible media of the part, in source order. See [`MediaPlacement`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<MediaSlot>,
}

/// Where a painter puts a media slot (DECK_DESIGN §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaPlacement {
    /// Linked audio: controls next to the part's text.
    BesideText,
    /// Linked image or video: directly below the part's text.
    BelowText,
    /// A media-only part: at the part's own position.
    Standalone,
    /// Note-level media: in the row between the front and the answer.
    NoteRow,
}

/// A visible media item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaSlot {
    /// Stable path of the media item in the note, such as
    /// `prompt[0].media[1]` or `media[0]`. The same item has the same key on
    /// the front and the back.
    pub key: String,
    pub kind: MediaKind,
    /// Asset path or blob reference, unchanged from the input.
    pub src: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub placement: MediaPlacement,
    /// Natural width in pixels, when known (images and videos). A painter
    /// reserves the aspect ratio before the file loads. Absent: unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Natural height in pixels, when known. Set together with `width`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// An entry of an autoplay list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayItem {
    /// The [`MediaSlot::key`] of the media.
    pub key: String,
    pub kind: MediaKind,
    pub src: String,
}

/// A typed-answer slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedSlot {
    pub slot: u32,
    /// The expected answer as text, on the back only (the front never holds
    /// a hidden answer). Compare with [`crate::compare_typed`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// The cloze ID for a cloze input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloze: Option<String>,
}

/// Text direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    Ltr,
    Rtl,
    Auto,
}

/// Attributes every block can carry.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BlockAttrs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<Dir>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

impl BlockAttrs {
    pub fn is_empty(&self) -> bool {
        *self == BlockAttrs::default()
    }
}

/// A block of content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Paragraph {
        inlines: Vec<Inline>,
        #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
        attrs: BlockAttrs,
    },
    Heading {
        /// 1 to 6.
        level: u8,
        inlines: Vec<Inline>,
        #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
        attrs: BlockAttrs,
    },
    Blockquote {
        blocks: Vec<Block>,
        #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
        attrs: BlockAttrs,
    },
    Div {
        blocks: Vec<Block>,
        #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
        attrs: BlockAttrs,
    },
    /// `pre`, optionally with a highlighted `code[data-language]`
    /// ([`Style::highlight`]). Whitespace and newlines in the text are
    /// significant and are not collapsed.
    CodeBlock {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        inlines: Vec<Inline>,
        #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
        attrs: BlockAttrs,
    },
    List {
        ordered: bool,
        /// The `start` attribute as written.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<i64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reversed: bool,
        /// The `type` attribute as written.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number_type: Option<NumberType>,
        items: Vec<ListItem>,
        #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
        attrs: BlockAttrs,
    },
    DefinitionList {
        entries: Vec<DefinitionEntry>,
        #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
        attrs: BlockAttrs,
    },
    Table {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        caption: Vec<Block>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        head: Vec<TableRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        body: Vec<TableRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        foot: Vec<TableRow>,
        /// The number of grid columns.
        columns: u32,
        #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
        attrs: BlockAttrs,
    },
    /// `math` with `display="block"`, on its own line.
    Math {
        /// Sanitized MathML source, laid out by the math engine.
        mathml: String,
        /// Styles of enclosing inline elements, such as a color or a shown
        /// cloze answer.
        #[serde(default, skip_serializing_if = "Style::is_plain")]
        style: Style,
        #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
        attrs: BlockAttrs,
    },
    /// `hr`.
    Rule,
}

/// The `type` attribute of `ol`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumberType {
    /// `1`
    Decimal,
    /// `a`
    LowerAlpha,
    /// `A`
    UpperAlpha,
    /// `i`
    LowerRoman,
    /// `I`
    UpperRoman,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListItem {
    /// The marker to draw, already computed: `"3."`, `"c."`, `"iv."`, `"•"`.
    /// Empty for content that is not inside an `li`.
    pub marker: String,
    /// The `value` attribute as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<i64>,
    pub blocks: Vec<Block>,
    #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
    pub attrs: BlockAttrs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefinitionKind {
    /// `dt`
    Term,
    /// `dd`
    Description,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DefinitionEntry {
    pub kind: DefinitionKind,
    pub blocks: Vec<Block>,
    #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
    pub attrs: BlockAttrs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableRow {
    pub cells: Vec<TableCell>,
    #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
    pub attrs: BlockAttrs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellScope {
    Row,
    Col,
    Rowgroup,
    Colgroup,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableCell {
    /// `th` rather than `td`.
    pub header: bool,
    /// The grid column this cell starts in, from 0, after earlier row spans.
    pub column: u32,
    pub colspan: u32,
    /// Already resolved: never 0, never past the end of the row group.
    pub rowspan: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<CellScope>,
    pub blocks: Vec<Block>,
    #[serde(default, skip_serializing_if = "BlockAttrs::is_empty")]
    pub attrs: BlockAttrs,
}

/// Inline content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Inline {
    /// Text with whitespace already collapsed as a browser would.
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Style::is_plain")]
        style: Style,
    },
    LineBreak,
    /// One ruby pair: a base with its annotation (`rt`). `rp` is dropped.
    Ruby {
        base: Vec<Inline>,
        annotation: Vec<Inline>,
    },
    /// Inline math.
    Math {
        /// Sanitized MathML source, laid out by the math engine.
        mathml: String,
        #[serde(default, skip_serializing_if = "Style::is_plain")]
        style: Style,
    },
    /// A hidden cloze answer on the front. The answer is not in the tree.
    ClozeHole {
        cloze: String,
        /// What to draw: `[…]` or `[hint]`.
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    /// A typed-answer input in place of a hidden cloze answer.
    Input {
        slot: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cloze: Option<String>,
        /// The cloze hint, as a placeholder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
    },
}

/// Vertical position of text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Baseline {
    #[default]
    Normal,
    Sub,
    Super,
}

/// A shown cloze answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClozeMark {
    pub cloze: String,
    /// The cloze this card asks for (shown after the reveal).
    pub active: bool,
}

/// The full style of a run of text. Each flag comes from an element:
/// `strong`/`b` bold, `em`/`i` italic, `u` underline, `s` strike, and so on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub underline: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub strike: bool,
    /// `ins`
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub inserted: bool,
    /// `del`
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// `mark`. Its highlight is `background` when set, else the default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mark: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub small: bool,
    #[serde(skip_serializing_if = "is_normal")]
    pub baseline: Baseline,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub kbd: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub samp: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub var: bool,
    /// Inline `code`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub code: bool,
    /// The `href` of the enclosing `a`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<ColorName>,
    /// A `lang` attribute inside the HTML.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<Dir>,
    /// A `title` attribute (a tooltip or accessible description).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The code highlight kind, inside a highlighted code block.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight: Option<HighlightKind>,
    /// Set inside a shown cloze answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloze: Option<ClozeMark>,
}

impl Style {
    pub fn is_plain(&self) -> bool {
        *self == Style::default()
    }
}

fn is_normal(baseline: &Baseline) -> bool {
    *baseline == Baseline::Normal
}

/// An occlusion image and its masks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcclusionNode {
    /// Always `image`.
    pub key: String,
    pub src: String,
    pub alt: String,
    pub width: u32,
    pub height: u32,
    pub hide: Hide,
    /// Every mask, in note order.
    pub masks: Vec<MaskNode>,
}

/// How a painter draws a mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskState {
    /// Covered, not asked about.
    Covered,
    /// Covered and highlighted: the mask this card asks about.
    Active,
    /// Not covered. The active mask after the reveal, or context under
    /// `hide: one`.
    Uncovered,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaskNode {
    pub id: String,
    pub state: MaskState,
    /// The mask this card asks about (so a painter can outline it once
    /// uncovered).
    pub active: bool,
    pub shapes: Vec<Shape>,
}
