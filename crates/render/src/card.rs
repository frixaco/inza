//! Card assembly per note type and side (DECK_DESIGN §7, §8, §11 Rendering).

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::build::{Builder, ClozeMode};
use crate::input::{Content, Hide, Media, MediaKind, MediaSide, Note, NoteBody};
use crate::tree::{
    Block, Card, Dir, Field, FrontSize, Inline, MaskNode, MaskState, MediaPlacement, MediaSlot,
    NoteType, OcclusionNode, PartNode, PlayItem, Section, Side, TypedSlot,
};

/// Learner settings that change how a card renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RenderOptions {
    /// Typed answers (DECK_DESIGN §8). When off, typed notes render as
    /// ordinary cards.
    pub typed_answers: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            typed_answers: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RenderError {
    /// The note produces no card with this variant ID.
    UnknownVariant { variant: String },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::UnknownVariant { variant } => {
                write!(f, "the note has no card with variant ID {variant:?}")
            }
        }
    }
}

impl std::error::Error for RenderError {}

/// The variant IDs of a note's cards, in card order (DECK_DESIGN §9).
pub fn card_variants(note: &Note) -> Vec<String> {
    match &note.body {
        NoteBody::PromptResponse(pr) => {
            let mut out = vec![String::new()];
            if pr.reverse.is_some() {
                out.push("reverse".to_string());
            }
            out
        }
        NoteBody::Cloze(cloze) => {
            let mut out: Vec<String> = Vec::new();
            for html in cloze.text.parts.iter().filter_map(|p| p.html.as_deref()) {
                for id in inza_html::cloze_ids(&inza_html::parse(html, true)) {
                    if !out.contains(&id) {
                        out.push(id);
                    }
                }
            }
            out
        }
        NoteBody::Occlusion(occlusion) => {
            let mut out: Vec<String> = Vec::new();
            for mask in &occlusion.masks {
                if !out.contains(&mask.id) {
                    out.push(mask.id.clone());
                }
            }
            out
        }
    }
}

/// Renders one side of one card.
pub fn render_card(
    note: &Note,
    variant: &str,
    side: Side,
    options: &RenderOptions,
) -> Result<Card, RenderError> {
    if !card_variants(note).iter().any(|v| v == variant) {
        return Err(RenderError::UnknownVariant {
            variant: variant.to_string(),
        });
    }
    let mut card = assemble(note, variant, side, options);
    let front_keys: HashSet<String> = match side {
        Side::Front => {
            card.front_size = front_size(&card);
            HashSet::new()
        }
        Side::Back => {
            let front = assemble(note, variant, Side::Front, options);
            card.front_size = front_size(&front);
            playable(&front).into_iter().map(|item| item.key).collect()
        }
    };
    card.autoplay = playable(&card)
        .into_iter()
        .filter(|item| !front_keys.contains(&item.key))
        .collect();
    Ok(card)
}

/// Audio and video in content order, without collapsed sections.
fn playable(card: &Card) -> Vec<PlayItem> {
    let mut slots: Vec<&MediaSlot> = Vec::new();
    for section in card.front.iter() {
        section_media(section, &mut slots);
    }
    slots.extend(card.note_media.iter());
    for section in card.answer.iter() {
        section_media(section, &mut slots);
    }
    for part in &card.personal {
        slots.extend(part.media.iter());
    }
    slots
        .into_iter()
        .filter(|slot| slot.kind.is_playable())
        .map(|slot| PlayItem {
            key: slot.key.clone(),
            kind: slot.kind,
            src: slot.src.clone(),
        })
        .collect()
}

fn section_media<'c>(section: &'c Section, out: &mut Vec<&'c MediaSlot>) {
    if let Section::Content {
        parts,
        collapsed: false,
        ..
    } = section
    {
        for part in parts {
            out.extend(part.media.iter());
        }
    }
}

struct Assembler<'n> {
    note: &'n Note,
    side: Side,
    typed: Vec<TypedSlot>,
}

fn assemble(note: &Note, variant: &str, side: Side, options: &RenderOptions) -> Card {
    let mut a = Assembler {
        note,
        side,
        typed: Vec::new(),
    };
    let back = side == Side::Back;
    let mut front = Vec::new();
    let mut answer = Vec::new();
    let note_type;
    match &note.body {
        NoteBody::PromptResponse(pr) => {
            note_type = NoteType::PromptResponse;
            if variant == "reverse" {
                let reverse = pr.reverse.as_ref().expect("checked variant");
                front.extend(a.section(Field::Reverse, "reverse", reverse, false));
                if back {
                    answer.extend(a.section(Field::Prompt, "prompt", &pr.prompt, false));
                    // An answer part equal to a reverse part is not shown again.
                    let shown: HashSet<String> = reverse
                        .parts
                        .iter()
                        .filter_map(|p| p.html.as_deref().map(normalized_html))
                        .collect();
                    let parts = a.parts("answer", &pr.answer, ClozeMode::Off, &shown);
                    answer.extend(content_section(Field::Answer, parts, false));
                }
            } else {
                front.extend(a.section(Field::Prompt, "prompt", &pr.prompt, false));
                if let Some(hint) = &pr.hint
                    && !back
                {
                    front.extend(a.section(Field::Hint, "hint", hint, true));
                }
                if let Some(expected) = &pr.typed
                    && options.typed_answers
                {
                    a.typed.push(TypedSlot {
                        slot: 0,
                        expected: back.then(|| expected.clone()),
                        cloze: None,
                    });
                    front.push(if back {
                        Section::TypedResults { slots: vec![0] }
                    } else {
                        Section::TypedInput { slot: 0 }
                    });
                }
                if back {
                    answer.extend(a.section(Field::Answer, "answer", &pr.answer, false));
                }
            }
        }
        NoteBody::Cloze(cloze) => {
            note_type = NoteType::Cloze;
            let typed = cloze.typed && options.typed_answers;
            let mode = if back {
                ClozeMode::Back {
                    active: variant,
                    typed,
                }
            } else {
                ClozeMode::Front {
                    active: variant,
                    typed,
                }
            };
            let parts = a.parts("text", &cloze.text, mode, &HashSet::new());
            front.extend(content_section(Field::Text, parts, false));
            if back && !a.typed.is_empty() {
                front.push(Section::TypedResults {
                    slots: a.typed.iter().map(|slot| slot.slot).collect(),
                });
            }
            if let Some(extra) = &cloze.extra
                && back
            {
                answer.extend(a.section(Field::Extra, "extra", extra, false));
            }
        }
        NoteBody::Occlusion(occlusion) => {
            note_type = NoteType::Occlusion;
            if let Some(prompt) = &occlusion.prompt {
                front.extend(a.section(Field::Prompt, "prompt", prompt, false));
            }
            let masks = occlusion
                .masks
                .iter()
                .map(|mask| {
                    let active = mask.id == variant;
                    let state = match (active, back, occlusion.hide) {
                        (true, false, _) => MaskState::Active,
                        (true, true, _) => MaskState::Uncovered,
                        (false, _, Hide::All) => MaskState::Covered,
                        (false, _, Hide::One) => MaskState::Uncovered,
                    };
                    MaskNode {
                        id: mask.id.clone(),
                        state,
                        active,
                        shapes: mask.shapes.clone(),
                    }
                })
                .collect();
            front.push(Section::Occlusion {
                occlusion: OcclusionNode {
                    key: "image".to_string(),
                    src: occlusion.image.src.clone(),
                    alt: occlusion.image.alt.clone(),
                    width: occlusion.image.width,
                    height: occlusion.image.height,
                    hide: occlusion.hide,
                    masks,
                },
            });
            if back {
                if let Some(mask) = occlusion.masks.iter().find(|m| m.id == variant) {
                    let key = format!("masks[{}].answer", mask.id);
                    answer.extend(a.section(Field::MaskAnswer, &key, &mask.answer, false));
                }
                if let Some(extra) = &occlusion.extra {
                    answer.extend(a.section(Field::Extra, "extra", extra, false));
                }
            }
        }
    }
    let note_media = note
        .media
        .iter()
        .enumerate()
        .filter(|(_, m)| a.visible(m))
        .map(|(i, m)| media_slot(format!("media[{i}]"), m, MediaPlacement::NoteRow))
        .collect();
    let personal = match &note.personal {
        Some(personal) if back => a.parts("personal", personal, ClozeMode::Off, &HashSet::new()),
        _ => Vec::new(),
    };
    Card {
        note_type,
        variant: variant.to_string(),
        side,
        lang: note.language.clone(),
        front_size: FrontSize::Normal,
        front,
        note_media,
        answer,
        personal,
        typed: a.typed,
        autoplay: Vec::new(),
    }
}

impl Assembler<'_> {
    fn visible(&self, media: &Media) -> bool {
        matches!(
            (media.side, self.side),
            (MediaSide::Both, _) | (MediaSide::Front, Side::Front) | (MediaSide::Back, Side::Back)
        )
    }

    fn section(
        &mut self,
        field: Field,
        key: &str,
        content: &Content,
        collapsed: bool,
    ) -> Option<Section> {
        let parts = self.parts(key, content, ClozeMode::Off, &HashSet::new());
        content_section(field, parts, collapsed)
    }

    /// The parts of `content` that show something. A part whose HTML
    /// renders the same as one in `shown` is left out.
    fn parts(
        &mut self,
        key: &str,
        content: &Content,
        mode: ClozeMode<'_>,
        shown: &HashSet<String>,
    ) -> Vec<PartNode> {
        let allow_cloze = !matches!(mode, ClozeMode::Off);
        let mut out = Vec::new();
        for (i, part) in content.parts.iter().enumerate() {
            if let Some(html) = &part.html
                && !shown.is_empty()
                && shown.contains(&normalized_html(html))
            {
                continue;
            }
            let part_key = format!("{key}[{i}]");
            let blocks = match &part.html {
                Some(html) => {
                    Builder::new(mode, &mut self.typed).blocks(&inza_html::parse(html, allow_cloze))
                }
                None => Vec::new(),
            };
            let media: Vec<MediaSlot> = part
                .media
                .iter()
                .enumerate()
                .filter(|(_, m)| self.visible(m))
                .map(|(j, m)| {
                    let placement = match (part.html.is_some(), m.kind) {
                        (false, _) => MediaPlacement::Standalone,
                        (true, MediaKind::Audio) => MediaPlacement::BesideText,
                        (true, _) => MediaPlacement::BelowText,
                    };
                    media_slot(format!("{part_key}.media[{j}]"), m, placement)
                })
                .collect();
            if blocks.is_empty() && media.is_empty() {
                continue;
            }
            let lang = part.language.clone().or_else(|| self.note.language.clone());
            out.push(PartNode {
                key: part_key,
                label: part.label.clone(),
                dir: lang.as_deref().map(lang_dir),
                lang,
                blocks,
                media,
            });
        }
        out
    }
}

fn content_section(field: Field, parts: Vec<PartNode>, collapsed: bool) -> Option<Section> {
    (!parts.is_empty()).then_some(Section::Content {
        field,
        collapsed,
        parts,
    })
}

fn media_slot(key: String, media: &Media, placement: MediaPlacement) -> MediaSlot {
    MediaSlot {
        key,
        kind: media.kind,
        src: media.src.clone(),
        alt: media.alt.clone(),
        label: media.label.clone(),
        placement,
        width: media.width,
        height: media.height,
    }
}

/// The base direction of a BCP 47 language tag: `rtl` for right-to-left
/// scripts (by script subtag, else by primary language), else `ltr`.
pub(crate) fn lang_dir(lang: &str) -> Dir {
    const RTL_SCRIPTS: [&str; 10] = [
        "arab", "hebr", "thaa", "syrc", "nkoo", "adlm", "rohg", "mand", "samr", "yezi",
    ];
    const RTL_LANGS: [&str; 16] = [
        "ar", "arc", "ckb", "dv", "fa", "he", "iw", "ks", "ku-arab", "ps", "sd", "syr", "ug", "ur",
        "yi", "nqo",
    ];
    let lower = lang.to_ascii_lowercase();
    let mut subtags = lower.split(['-', '_']);
    let primary = subtags.next().unwrap_or("");
    for sub in subtags {
        if sub.len() == 4 && sub.chars().all(|c| c.is_ascii_alphabetic()) {
            return if RTL_SCRIPTS.contains(&sub) {
                Dir::Rtl
            } else {
                Dir::Ltr
            };
        }
    }
    if RTL_LANGS.contains(&primary) {
        Dir::Rtl
    } else {
        Dir::Ltr
    }
}

/// The [`FrontSize`] role of a rendered front (rule in its doc).
fn front_size(front: &Card) -> FrontSize {
    if front.note_type == NoteType::Occlusion {
        return FrontSize::Normal;
    }
    let mut text_parts = Vec::new();
    for section in &front.front {
        match section {
            Section::Content {
                collapsed: false,
                parts,
                field: Field::Prompt | Field::Reverse | Field::Text,
            } => text_parts.extend(parts.iter()),
            Section::Content { .. } | Section::TypedInput { .. } | Section::TypedResults { .. } => {
            }
            Section::Occlusion { .. } => return FrontSize::Normal,
        }
    }
    let [part] = text_parts.as_slice() else {
        return FrontSize::Normal;
    };
    if part.label.is_some() {
        return FrontSize::Normal;
    }
    let [Block::Paragraph { inlines, .. }] = part.blocks.as_slice() else {
        return FrontSize::Normal;
    };
    let mut text = String::new();
    let mut has_input = false;
    if !flat_text(inlines, &mut text, &mut has_input) {
        return FrontSize::Normal;
    }
    let collapsed = text.split_whitespace().collect::<Vec<_>>();
    let chars: usize = collapsed.iter().map(|w| w.chars().count()).sum::<usize>()
        + collapsed.len().saturating_sub(1);
    let ends_sentence = collapsed
        .last()
        .and_then(|w| w.chars().last())
        .is_some_and(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？'));
    if front.note_type != NoteType::Cloze
        && !has_input
        && !collapsed.is_empty()
        && collapsed.len() <= 2
        && chars <= 16
        && !ends_sentence
    {
        FrontSize::Word
    } else if chars <= 80 && (!collapsed.is_empty() || has_input) {
        FrontSize::Sentence
    } else {
        FrontSize::Normal
    }
}

/// Appends the visible text of inline content. False for content that is
/// not a simple run of text (a line break).
fn flat_text(inlines: &[Inline], out: &mut String, has_input: &mut bool) -> bool {
    for inline in inlines {
        match inline {
            Inline::Text { text, .. } => out.push_str(text),
            Inline::Ruby { base, .. } => {
                if !flat_text(base, out, has_input) {
                    return false;
                }
            }
            Inline::Math { .. } => out.push('x'),
            Inline::ClozeHole { text, .. } => out.push_str(text),
            Inline::Input { .. } => {
                *has_input = true;
                out.push_str("___");
            }
            Inline::LineBreak => return false,
        }
    }
    true
}

/// HTML compared by what it renders: sanitized and serialized, trimmed.
fn normalized_html(html: &str) -> String {
    inza_html::to_html(&inza_html::parse(html, false))
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Cloze, Part, PromptResponse};

    fn pr(prompt: &str) -> Note {
        Note {
            language: Some("en".into()),
            media: Vec::new(),
            personal: None,
            body: NoteBody::PromptResponse(PromptResponse {
                prompt: Content::html(prompt),
                answer: Content::html("x"),
                hint: None,
                typed: None,
                reverse: None,
            }),
        }
    }

    fn size(note: &Note, variant: &str, side: Side) -> FrontSize {
        render_card(note, variant, side, &RenderOptions::default())
            .unwrap()
            .front_size
    }

    #[test]
    fn front_size_rule() {
        for (html, want) in [
            ("私", FrontSize::Word),
            ("der Tisch", FrontSize::Word),
            ("<ruby>私<rt>わたし</rt></ruby>", FrontSize::Word),
            ("Symbol for oxygen?", FrontSize::Sentence),
            ("a very long word list", FrontSize::Sentence),
            ("one two three", FrontSize::Sentence),
            ("<p>One.</p><p>Two.</p>", FrontSize::Normal),
            ("a<br>b", FrontSize::Normal),
            (&"x ".repeat(50), FrontSize::Normal),
            ("<ul><li>a</li></ul>", FrontSize::Normal),
        ] {
            let note = pr(html);
            assert_eq!(size(&note, "", Side::Front), want, "{html}");
            assert_eq!(size(&note, "", Side::Back), want, "back: {html}");
        }
        let cloze = Note {
            language: None,
            media: Vec::new(),
            personal: None,
            body: NoteBody::Cloze(Cloze {
                text: Content::html(r#"<span data-cloze="c1">word</span>"#),
                extra: None,
                typed: false,
            }),
        };
        assert_eq!(size(&cloze, "c1", Side::Front), FrontSize::Sentence);
        assert_eq!(size(&cloze, "c1", Side::Back), FrontSize::Sentence);
    }

    #[test]
    fn reverse_back_hides_only_parts_shown_on_the_front() {
        let part = |html: &str| Part {
            label: None,
            html: Some(html.into()),
            language: None,
            media: Vec::new(),
        };
        let mut note = pr("p");
        let NoteBody::PromptResponse(body) = &mut note.body else {
            unreachable!()
        };
        // The first answer part shows nothing, so it has no part node.
        body.answer = Content {
            parts: vec![part("<p> </p>"), part("B"), part("<b>R</b>")],
        };
        body.reverse = Some(Content::html("<b>R</b>"));
        let card = render_card(&note, "reverse", Side::Back, &RenderOptions::default()).unwrap();
        let keys: Vec<&str> = card
            .answer
            .iter()
            .filter_map(|s| match s {
                Section::Content {
                    field: Field::Answer,
                    parts,
                    ..
                } => Some(parts.iter().map(|p| p.key.as_str())),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(keys, ["answer[1]"]);
    }

    #[test]
    fn part_direction_from_language() {
        assert_eq!(lang_dir("ar"), Dir::Rtl);
        assert_eq!(lang_dir("he-IL"), Dir::Rtl);
        assert_eq!(lang_dir("az-Arab"), Dir::Rtl);
        assert_eq!(lang_dir("sd-Deva"), Dir::Ltr);
        assert_eq!(lang_dir("en"), Dir::Ltr);
        assert_eq!(lang_dir("ja"), Dir::Ltr);
        let card = render_card(&pr("x"), "", Side::Front, &RenderOptions::default()).unwrap();
        let Section::Content { parts, .. } = &card.front[0] else {
            panic!()
        };
        assert_eq!(parts[0].dir, Some(Dir::Ltr));
    }
}
