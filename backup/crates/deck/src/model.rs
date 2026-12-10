//! The typed, normalised model of an Open Deck package.
//!
//! Short forms are normalised: a content string becomes one part, omitted
//! defaults (`side: both`, `hide: all`, `format_version: 1`) are explicit, and
//! empty lists equal omitted lists. Two files that differ only in formatting
//! produce equal models.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The only `format_version` this reader supports.
pub const FORMAT_VERSION: u32 = 1;

/// Package files: package-relative path (with `/` separators) to bytes.
pub type Files = BTreeMap<String, Vec<u8>>;

/// `deck.yaml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format_version: u32,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

/// A whole package: manifest, note files in load order, and asset bytes.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Package {
    pub manifest: Manifest,
    /// Note files sorted by path (Unicode code point order).
    pub note_files: Vec<NoteFile>,
    /// Files under `assets/`, keyed by package-relative path.
    pub assets: BTreeMap<String, Vec<u8>>,
}

impl Default for Manifest {
    fn default() -> Self {
        Manifest {
            format_version: FORMAT_VERSION,
            id: String::new(),
            title: String::new(),
            description: None,
            language: None,
            license: None,
        }
    }
}

/// One file under `notes/`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteFile {
    /// Package-relative path, such as `notes/basics.yaml`.
    pub path: String,
    pub notes: Vec<Note>,
}

/// A note. Fields shared by every type are here; type fields are in `body`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Note-level (standalone) media.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<Media>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal: Option<Content>,
    #[serde(flatten)]
    pub body: NoteBody,
}

/// The note type and its fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NoteBody {
    PromptResponse(PromptResponse),
    Cloze(Cloze),
    Occlusion(Occlusion),
}

/// The three note types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteType {
    PromptResponse,
    Cloze,
    Occlusion,
}

impl NoteType {
    pub const ALL: [NoteType; 3] = [
        NoteType::PromptResponse,
        NoteType::Cloze,
        NoteType::Occlusion,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            NoteType::PromptResponse => "prompt_response",
            NoteType::Cloze => "cloze",
            NoteType::Occlusion => "occlusion",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        NoteType::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

impl NoteBody {
    pub fn note_type(&self) -> NoteType {
        match self {
            NoteBody::PromptResponse(_) => NoteType::PromptResponse,
            NoteBody::Cloze(_) => NoteType::Cloze,
            NoteBody::Occlusion(_) => NoteType::Occlusion,
        }
    }
}

impl Note {
    pub fn note_type(&self) -> NoteType {
        self.body.note_type()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cloze {
    pub text: Content,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Content>,
    /// `typed: true`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Occlusion {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Content>,
    pub image: OcclusionImage,
    pub masks: Vec<Mask>,
    #[serde(default)]
    pub hide: Hide,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Content>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OcclusionImage {
    pub src: String,
    pub alt: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hide {
    #[default]
    All,
    One,
}

impl Hide {
    pub fn as_str(self) -> &'static str {
        match self {
            Hide::All => "all",
            Hide::One => "one",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    pub id: String,
    pub answer: Content,
    pub shapes: Vec<Shape>,
}

/// A mask shape in the image's natural pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Shape {
    Rect { x: f64, y: f64, w: f64, h: f64 },
    Ellipse { x: f64, y: f64, w: f64, h: f64 },
    Polygon { points: Vec<[f64; 2]> },
}

/// Content: always a non-empty list of parts after normalisation.
pub type Content = Vec<Part>;

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Part {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<Media>,
}

impl Part {
    /// A part with only HTML (what the string short form means).
    pub fn html(html: impl Into<String>) -> Self {
        Part {
            html: Some(html.into()),
            ..Part::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Audio,
    Video,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Audio => "audio",
            MediaKind::Video => "video",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[default]
    Both,
    Front,
    Back,
}

impl Side {
    pub fn as_str(self) -> &'static str {
        match self {
            Side::Both => "both",
            Side::Front => "front",
            Side::Back => "back",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Media {
    pub kind: MediaKind,
    pub src: String,
    /// Required for images; absent for audio and video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    /// Audio and video only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub side: Side,
}

/// A card identity (§9).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CardId {
    pub deck_id: String,
    pub note_id: String,
    /// `""` for the forward card, `reverse`, a cloze ID, or a mask ID.
    pub variant_id: String,
}

impl Package {
    /// Notes in load order.
    pub fn notes(&self) -> impl Iterator<Item = &Note> {
        self.note_files.iter().flat_map(|f| f.notes.iter())
    }
}
