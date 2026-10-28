//! Content hashes for import (DECK_DESIGN §11 "Prepare").
//!
//! Hashes cover the normalised model, never YAML text, so formatting-only
//! changes (indentation, comments, key order, quoting style, short versus
//! long content form, written-out defaults) do not change them.

use std::collections::BTreeMap;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::model::*;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of an asset's bytes, as lowercase hex. This is also the media
/// blob ID used by sync.
pub fn asset_hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn trim_content(c: &Content) -> Content {
    c.iter()
        .map(|p| Part {
            html: p.html.as_ref().map(|h| h.trim().to_string()),
            label: p.label.as_ref().map(|l| l.trim().to_string()),
            language: p.language.clone(),
            media: trim_media(&p.media),
        })
        .collect()
}

fn trim_media(m: &[Media]) -> Vec<Media> {
    m.iter()
        .map(|m| Media {
            alt: m.alt.as_ref().map(|s| s.trim().to_string()),
            label: m.label.as_ref().map(|s| s.trim().to_string()),
            ..m.clone()
        })
        .collect()
}

/// Leading and trailing whitespace of HTML and text is never visible, and
/// block scalars add a trailing newline; both are formatting.
fn normalise(note: &Note) -> Note {
    let mut n = note.clone();
    n.media = trim_media(&n.media);
    n.personal = n.personal.as_ref().map(trim_content);
    n.body = match &note.body {
        NoteBody::PromptResponse(pr) => NoteBody::PromptResponse(PromptResponse {
            prompt: trim_content(&pr.prompt),
            answer: trim_content(&pr.answer),
            hint: pr.hint.as_ref().map(trim_content),
            typed: pr.typed.as_ref().map(|t| t.trim().to_string()),
            reverse: pr.reverse.as_ref().map(trim_content),
        }),
        NoteBody::Cloze(c) => NoteBody::Cloze(Cloze {
            text: trim_content(&c.text),
            extra: c.extra.as_ref().map(trim_content),
            typed: c.typed,
        }),
        NoteBody::Occlusion(o) => NoteBody::Occlusion(Occlusion {
            prompt: o.prompt.as_ref().map(trim_content),
            image: OcclusionImage {
                src: o.image.src.clone(),
                alt: o.image.alt.trim().to_string(),
            },
            masks: o
                .masks
                .iter()
                .map(|m| Mask {
                    id: m.id.clone(),
                    answer: trim_content(&m.answer),
                    shapes: m.shapes.clone(),
                })
                .collect(),
            hide: o.hide,
            extra: o.extra.as_ref().map(trim_content),
        }),
    };
    n
}

fn digest<T: Serialize + ?Sized>(domain: &str, value: &T) -> String {
    let json = serde_json::to_vec(value).expect("model serializes");
    let mut h = Sha256::new();
    h.update(b"inza-deck/1\0");
    h.update(domain.as_bytes());
    h.update(b"\0");
    h.update(&json);
    hex(&h.finalize())
}

/// Hash of a note's content: everything except `id` and `personal`. Two
/// notes with the same content hash are a possible rename.
pub fn note_hash(note: &Note) -> String {
    let mut n = normalise(note);
    n.id = String::new();
    n.personal = None;
    let mut tags = n.tags.clone();
    tags.sort();
    n.tags = tags;
    digest("note", &n)
}

/// Per-field hashes for the three-way merge (§11 "Learner edits"): every
/// top-level field except `id`, `type`, and `personal`, with each occlusion
/// mask as its own field (`masks/<mask id>`). Absent optional fields have no
/// entry. Tags are hashed as a set.
pub fn note_field_hashes(note: &Note) -> BTreeMap<String, String> {
    let n = normalise(note);
    let mut out = BTreeMap::new();
    let mut put = |name: &str, value: &dyn erased::Ser| {
        out.insert(name.to_string(), value.hash(name));
    };
    if !n.tags.is_empty() {
        let mut tags = n.tags.clone();
        tags.sort();
        tags.dedup();
        put("tags", &tags);
    }
    if let Some(l) = &n.language {
        put("language", l);
    }
    if !n.media.is_empty() {
        put("media", &n.media);
    }
    match &n.body {
        NoteBody::PromptResponse(pr) => {
            put("prompt", &pr.prompt);
            put("answer", &pr.answer);
            if let Some(h) = &pr.hint {
                put("hint", h);
            }
            if let Some(t) = &pr.typed {
                put("typed", t);
            }
            if let Some(r) = &pr.reverse {
                put("reverse", r);
            }
        }
        NoteBody::Cloze(c) => {
            put("text", &c.text);
            if let Some(e) = &c.extra {
                put("extra", e);
            }
            if c.typed {
                put("typed", &true);
            }
        }
        NoteBody::Occlusion(o) => {
            if let Some(p) = &o.prompt {
                put("prompt", p);
            }
            put("image", &o.image);
            put("hide", &o.hide);
            if let Some(e) = &o.extra {
                put("extra", e);
            }
            for m in &o.masks {
                put(&format!("masks/{}", m.id), m);
            }
        }
    }
    out
}

mod erased {
    use serde::Serialize;

    /// Object-safe hashing of any serializable value.
    pub trait Ser {
        fn hash(&self, domain: &str) -> String;
    }

    impl<T: Serialize + ?Sized> Ser for T {
        fn hash(&self, domain: &str) -> String {
            super::digest(domain, self)
        }
    }
}
