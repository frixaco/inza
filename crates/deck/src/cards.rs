//! Card derivation (DECK_DESIGN §9).

use crate::html::{self, ClozeSpan};
use crate::model::*;

/// Every cloze span in a cloze `text`, in order, across parts.
pub fn cloze_spans(text: &Content) -> Vec<ClozeSpan> {
    text.iter()
        .filter_map(|p| p.html.as_deref())
        .flat_map(html::cloze_spans)
        .collect()
}

impl Note {
    /// Variant IDs in card order: the forward card before `reverse`, clozes
    /// in order of first appearance, masks in list order.
    pub fn variant_ids(&self) -> Vec<String> {
        match &self.body {
            NoteBody::PromptResponse(pr) => {
                let mut v = vec![String::new()];
                if pr.reverse.is_some() {
                    v.push("reverse".into());
                }
                v
            }
            NoteBody::Cloze(c) => {
                let mut v: Vec<String> = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for span in cloze_spans(&c.text) {
                    if seen.insert(span.id.clone()) {
                        v.push(span.id);
                    }
                }
                v
            }
            NoteBody::Occlusion(o) => o.masks.iter().map(|m| m.id.clone()).collect(),
        }
    }
}

impl Package {
    /// Every card identity, in new-card order (load order, then variant
    /// order within each note).
    pub fn cards(&self) -> Vec<CardId> {
        self.notes()
            .flat_map(|n| {
                n.variant_ids().into_iter().map(|v| CardId {
                    deck_id: self.manifest.id.clone(),
                    note_id: n.id.clone(),
                    variant_id: v,
                })
            })
            .collect()
    }
}
