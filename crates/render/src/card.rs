//! Card assembly per note type and side (DECK_DESIGN §7, §8, §11 Rendering).

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::build::{Builder, ClozeMode};
use crate::input::{Content, Hide, Media, MediaKind, MediaSide, Note, NoteBody};
use crate::sanitize::{SafeNode, sanitize, serialize};
use crate::tree::{
    Card, Field, MaskNode, MaskState, MediaPlacement, MediaSlot, NoteType, OcclusionNode, PartNode,
    PlayItem, Section, Side, TypedSlot,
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
            for part in &cloze.text.parts {
                if let Some(html) = &part.html {
                    collect_cloze_ids(&sanitize(html, true), &mut out);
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

fn collect_cloze_ids(nodes: &[SafeNode], out: &mut Vec<String>) {
    for node in nodes {
        if let SafeNode::Element(el) = node {
            if let Some(id) = el.attr("data-cloze")
                && !out.iter().any(|known| known == id)
            {
                out.push(id.to_string());
            }
            collect_cloze_ids(&el.children, out);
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
        Side::Front => HashSet::new(),
        Side::Back => playable(&assemble(note, variant, Side::Front, options))
            .into_iter()
            .map(|item| item.key)
            .collect(),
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
                    let parts = a
                        .parts("answer", &pr.answer, ClozeMode::Off)
                        .into_iter()
                        .zip(&pr.answer.parts)
                        .filter(|(_, part)| {
                            part.html
                                .as_deref()
                                .is_none_or(|html| !shown.contains(&normalized_html(html)))
                        })
                        .map(|(node, _)| node)
                        .collect();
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
            let parts = a.parts("text", &cloze.text, mode);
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
        Some(personal) if back => a.parts("personal", personal, ClozeMode::Off),
        _ => Vec::new(),
    };
    Card {
        note_type,
        variant: variant.to_string(),
        side,
        lang: note.language.clone(),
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
        let parts = self.parts(key, content, ClozeMode::Off);
        content_section(field, parts, collapsed)
    }

    fn parts(&mut self, key: &str, content: &Content, mode: ClozeMode<'_>) -> Vec<PartNode> {
        let allow_cloze = !matches!(mode, ClozeMode::Off);
        let mut out = Vec::new();
        for (i, part) in content.parts.iter().enumerate() {
            let part_key = format!("{key}[{i}]");
            let blocks = match &part.html {
                Some(html) => {
                    Builder::new(mode, &mut self.typed).blocks(&sanitize(html, allow_cloze))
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
            out.push(PartNode {
                key: part_key,
                label: part.label.clone(),
                lang: part.language.clone().or_else(|| self.note.language.clone()),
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
    }
}

/// HTML compared by what it renders: sanitized and serialized, trimmed.
fn normalized_html(html: &str) -> String {
    let mut out = String::new();
    serialize(&sanitize(html, false), &mut out);
    out.trim().to_string()
}
