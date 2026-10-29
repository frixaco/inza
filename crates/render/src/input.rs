//! Input types: the note content the renderer reads.
//!
//! These mirror the deck format (DECK_DESIGN.md §4, §7, §8) but do not depend
//! on any other Inza crate. The core maps stored notes onto them.

use serde::{Deserialize, Serialize};

/// The kind of a media item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Audio,
    Video,
}

impl MediaKind {
    /// Audio and video are played; images are not.
    pub fn is_playable(self) -> bool {
        matches!(self, MediaKind::Audio | MediaKind::Video)
    }
}

/// When a media item may be visible (DECK_DESIGN §7, "Front, back, and `side`").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaSide {
    Front,
    Back,
    #[default]
    Both,
}

/// One media item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Media {
    pub kind: MediaKind,
    /// Asset path or blob reference. The renderer passes it through unchanged.
    pub src: String,
    /// Image description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    /// Audio or video name for accessibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub side: MediaSide,
    /// Natural width in pixels of an image or video, when the core knows it
    /// (it reads image headers on import). Passed through to the slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Natural height in pixels, with `width`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// One part of a content field (DECK_DESIGN §4).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<Media>,
}

/// A content field: a list of parts. In JSON it is either an HTML string (the
/// short form) or a list of parts.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(from = "ContentRepr", into = "Vec<Part>")]
pub struct Content {
    pub parts: Vec<Part>,
}

impl Content {
    /// The short form: one part with only `html`.
    pub fn html(html: impl Into<String>) -> Self {
        Content {
            parts: vec![Part {
                html: Some(html.into()),
                ..Part::default()
            }],
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ContentRepr {
    Html(String),
    Parts(Vec<Part>),
}

impl From<ContentRepr> for Content {
    fn from(repr: ContentRepr) -> Self {
        match repr {
            ContentRepr::Html(html) => Content::html(html),
            ContentRepr::Parts(parts) => Content { parts },
        }
    }
}

impl From<Content> for Vec<Part> {
    fn from(content: Content) -> Self {
        content.parts
    }
}

/// A `prompt_response` note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptResponse {
    pub prompt: Content,
    pub answer: Content,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<Content>,
    /// The expected typed answer for the forward card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse: Option<Content>,
}

/// A `cloze` note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cloze {
    pub text: Content,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Content>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub typed: bool,
}

/// What the front of an occlusion card covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hide {
    #[default]
    All,
    One,
}

/// The occlusion image. Dimensions are the image's natural pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OcclusionImage {
    pub src: String,
    pub alt: String,
    pub width: u32,
    pub height: u32,
}

/// A point in image pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// A mask shape in image pixels, `(0, 0)` at the top-left corner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    },
    /// The ellipse inside this bounding rectangle.
    Ellipse {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    },
    Polygon {
        points: Vec<Point>,
    },
}

/// One occlusion mask. It produces one card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mask {
    pub id: String,
    pub answer: Content,
    pub shapes: Vec<Shape>,
}

/// An `occlusion` note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Occlusion {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Content>,
    pub image: OcclusionImage,
    pub masks: Vec<Mask>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub hide: Hide,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Content>,
}

/// The fields that depend on the note type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NoteBody {
    PromptResponse(PromptResponse),
    Cloze(Cloze),
    Occlusion(Occlusion),
}

/// A note, ready to render.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    /// The note's language, or the deck's when the note has none. A part's
    /// own `language` overrides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Note-level (standalone) media, shown as a row between the front and
    /// the answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<Media>,
    /// The learner's own notes, shown last on the back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal: Option<Content>,
    pub body: NoteBody,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}
