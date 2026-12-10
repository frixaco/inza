//! Validation problems.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::yaml::Pos;

macro_rules! codes {
    ($($variant:ident = $name:literal,)*) => {
        /// A stable, machine-readable problem code. The string form (for
        /// example `html.class_attribute`) never changes meaning.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum ErrorCode {
            $(#[serde(rename = $name)] $variant,)*
        }

        impl ErrorCode {
            /// Every code, in declaration order.
            pub const ALL: &'static [ErrorCode] = &[$(ErrorCode::$variant,)*];

            /// The stable string form, as used in JSON output.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(ErrorCode::$variant => $name,)*
                }
            }
        }
    };
}

codes! {
    // Package layout.
    PackageMissingDeckYaml = "package.missing_deck_yaml",
    PackageZipInvalid = "package.zip_invalid",
    PackageZipLayout = "package.zip_layout",
    PackageNoteFileExtension = "package.note_file_extension",
    PackageNoNoteFile = "package.no_note_file",
    PackageNotUtf8 = "package.not_utf8",
    PackageUnreadable = "package.unreadable",
    PackageTooLarge = "package.too_large",
    // YAML rules (§1).
    YamlSyntax = "yaml.syntax",
    YamlDuplicateKey = "yaml.duplicate_key",
    YamlAnchor = "yaml.anchor",
    YamlAlias = "yaml.alias",
    YamlMergeKey = "yaml.merge_key",
    YamlTag = "yaml.tag",
    YamlMultipleDocuments = "yaml.multiple_documents",
    YamlComplexKey = "yaml.complex_key",
    YamlEmptyDocument = "yaml.empty_document",
    // Fields and values.
    FieldUnknown = "field.unknown",
    FieldMissing = "field.missing",
    FieldWrongType = "field.wrong_type",
    FieldCoerced = "field.unquoted_value",
    FieldNull = "field.null",
    FieldEmptyString = "field.empty_string",
    FieldBlankText = "field.blank_text",
    FieldEmptyList = "field.empty_list",
    FieldInvalidValue = "field.invalid_value",
    // Manifest.
    FormatUnknown = "deck.format",
    FormatVersionUnsupported = "deck.format_version_unsupported",
    // IDs.
    IdInvalid = "id.invalid",
    IdDuplicateNote = "id.duplicate_note",
    IdDuplicateMask = "id.duplicate_mask",
    // Tags and language.
    TagWhitespace = "tag.whitespace",
    TagEmptyLevel = "tag.empty_level",
    TagDuplicate = "tag.duplicate",
    LanguageInvalid = "language.invalid",
    // Notes and content.
    NoteTypeUnknown = "note.type_unknown",
    PartEmpty = "content.part_empty",
    ContentNothingOnFront = "content.nothing_on_front",
    MediaKindUnknown = "media.kind_unknown",
    MediaSideUnknown = "media.side_unknown",
    MediaSideNeverVisible = "media.side_never_visible",
    MediaAltMissing = "media.alt_missing",
    MediaAltNotImage = "media.alt_not_image",
    MediaLabelOnImage = "media.label_on_image",
    // Safe HTML (§6).
    HtmlSyntax = "html.syntax",
    HtmlElementNotAllowed = "html.element_not_allowed",
    HtmlMediaElement = "html.media_element",
    HtmlDocument = "html.document",
    HtmlComment = "html.comment",
    HtmlAttributeNotAllowed = "html.attribute_not_allowed",
    HtmlClassAttribute = "html.class_attribute",
    HtmlDuplicateAttribute = "html.duplicate_attribute",
    HtmlAttributeValue = "html.attribute_value",
    HtmlStyleNotAllowed = "html.style_not_allowed",
    HtmlStyleSyntax = "html.style_syntax",
    HtmlStyleProperty = "html.style_property",
    HtmlStyleDuplicate = "html.style_duplicate_property",
    HtmlStyleColor = "html.style_color",
    HtmlLinkScheme = "html.link_scheme",
    HtmlUnescapedLt = "html.unescaped_lt",
    HtmlUnescapedAmp = "html.unescaped_amp",
    HtmlUnclosedElement = "html.unclosed_element",
    HtmlUnexpectedEndTag = "html.unexpected_end_tag",
    HtmlSelfClosing = "html.self_closing",
    HtmlMathmlOutsideMath = "html.mathml_outside_math",
    HtmlHtmlInsideMath = "html.html_inside_math",
    HtmlParsesDifferently = "html.parses_differently",
    HtmlTooDeep = "html.too_deep",
    // Cloze (§8).
    ClozeOutsideText = "cloze.outside_text",
    ClozeNotSpan = "cloze.not_span",
    ClozeNested = "cloze.nested",
    ClozeEmptyAnswer = "cloze.empty_answer",
    ClozeEmptyHint = "cloze.empty_hint",
    ClozeInvalidId = "cloze.invalid_id",
    ClozeMissing = "cloze.missing",
    // Occlusion (§8).
    OcclusionImageUnusable = "occlusion.image_unusable",
    OcclusionImageAnimated = "occlusion.image_animated",
    ShapeKindUnknown = "shape.kind_unknown",
    ShapeSize = "shape.size",
    ShapeNotFinite = "shape.not_finite",
    ShapePolygonPoints = "shape.polygon_points",
    ShapeSelfIntersecting = "shape.polygon_self_intersecting",
    ShapeOutsideImage = "shape.outside_image",
    HideUnknown = "occlusion.hide_unknown",
    // Assets (§7).
    AssetPathInvalid = "asset.path_invalid",
    AssetMissing = "asset.missing",
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One validation problem. Readers list every problem in a package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    /// Stable code, such as `html.class_attribute`.
    pub code: ErrorCode,
    /// Package-relative file path, such as `notes/basics.yaml`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The note's ID, when the problem is inside a note with a usable ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_id: Option<String>,
    /// The note's 0-based position in its file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_index: Option<usize>,
    /// Field path relative to the note (or to `deck.yaml`), such as
    /// `answer[1].media[0].side`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// 1-based line, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// 1-based column in characters, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    /// What is wrong.
    pub message: String,
    /// The corrected text, when one can be suggested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl Problem {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Problem {
            code,
            file: None,
            note_id: None,
            note_index: None,
            field: None,
            line: None,
            column: None,
            message: message.into(),
            fix: None,
        }
    }

    pub(crate) fn file(mut self, file: &str) -> Self {
        self.file = Some(file.to_string());
        self
    }

    pub(crate) fn field(mut self, field: impl Into<String>) -> Self {
        let f: String = field.into();
        self.field = (!f.is_empty()).then_some(f);
        self
    }

    pub(crate) fn at(mut self, pos: Pos) -> Self {
        if pos.line > 0 {
            self.line = Some(pos.line);
            self.column = Some(pos.col);
        }
        self
    }

    pub(crate) fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }
}

impl fmt::Display for Problem {
    /// `notes/a.yaml:12:5: note oxygen, answer[1].html: message [code]`
    /// followed by an indented `fix:` block when a fix exists.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(file) = &self.file {
            write!(f, "{file}")?;
            if let (Some(l), Some(c)) = (self.line, self.column) {
                write!(f, ":{l}:{c}")?;
            }
            write!(f, ": ")?;
        }
        match (&self.note_id, self.note_index) {
            (Some(id), _) => write!(f, "note {id}")?,
            (None, Some(i)) => write!(f, "notes[{i}]")?,
            _ => {}
        }
        if let Some(field) = &self.field {
            if self.note_id.is_some() || self.note_index.is_some() {
                write!(f, ", ")?;
            }
            write!(f, "{field}")?;
        }
        if self.note_id.is_some() || self.note_index.is_some() || self.field.is_some() {
            write!(f, ": ")?;
        }
        write!(f, "{} [{}]", self.message, self.code)?;
        if let Some(fix) = &self.fix {
            write!(f, "\n  fix:")?;
            for line in fix.lines() {
                write!(f, "\n    {line}")?;
            }
        }
        Ok(())
    }
}

/// Every problem found in a package. An empty report means the package is
/// valid.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub problems: Vec<Problem>,
}

impl Report {
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
    }

    /// JSON for `inza deck check --json`.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("report serializes")
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, p) in self.problems.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{p}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Report {}
