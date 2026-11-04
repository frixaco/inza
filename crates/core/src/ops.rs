//! Deck, note, tag, and settings operations. Every entry point (apps, web,
//! CLI, MCP, API) calls these; each one is one commit on the local view.

use std::collections::{BTreeMap, BTreeSet};

use inza_deck as deck;
use inza_sync::event::Body;
use inza_sync::record::Record;
use inza_sync::types::{RecordId, RecordKey, Status};
use serde::{Deserialize, Serialize};

use crate::codec::{NULL, enc};
use crate::error::{Error, Result, invalid, not_found};
use crate::model::{self, AssetRef, Assets, CardRecordView, PresetView, UserSettingsView};
use crate::schema::{
    self, CARD, DECK, NOTE, NOTE_TYPE, PRESET, USER, card as cf, deck as df, note as nf,
};
use crate::store::{MEDIA_PRESENT, Store};

/// Changes to a deck's metadata. `None` leaves a field as it is; for the
/// optional fields, `Some(None)` clears them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DeckEdit {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<Option<String>>,
    #[serde(default)]
    pub language: Option<Option<String>>,
    #[serde(default)]
    pub license: Option<Option<String>>,
    #[serde(default)]
    pub preset: Option<String>,
}

/// A page of a deck's notes ([`Store::note_page`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteQuery {
    pub deck: String,
    /// Hierarchical: `jlpt` matches `jlpt/n5`. A note matches one of them.
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub include_archived: bool,
    /// Notes to skip, for paging.
    #[serde(default)]
    pub offset: u32,
    /// Notes to return at most. 0: no limit.
    #[serde(default)]
    pub limit: u32,
}

/// One page of a deck's notes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotePage {
    /// Notes that match, before `offset` and `limit`.
    pub total: u32,
    pub notes: Vec<model::NoteView>,
}

/// Every asset path a note's media names, including the occlusion image.
pub fn note_media_srcs(n: &deck::Note) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut c = |x: &deck::Content| {
        for p in x {
            for m in &p.media {
                out.insert(m.src.clone());
            }
        }
    };
    match &n.body {
        deck::NoteBody::PromptResponse(p) => {
            c(&p.prompt);
            c(&p.answer);
            if let Some(x) = &p.hint {
                c(x);
            }
            if let Some(x) = &p.reverse {
                c(x);
            }
        }
        deck::NoteBody::Cloze(z) => {
            c(&z.text);
            if let Some(x) = &z.extra {
                c(x);
            }
        }
        deck::NoteBody::Occlusion(o) => {
            if let Some(x) = &o.prompt {
                c(x);
            }
            for m in &o.masks {
                c(&m.answer);
            }
            if let Some(x) = &o.extra {
                c(x);
            }
        }
    }
    if let Some(p) = &n.personal {
        c(p);
    }
    for m in &n.media {
        out.insert(m.src.clone());
    }
    if let deck::NoteBody::Occlusion(o) = &n.body {
        out.insert(o.image.src.clone());
    }
    out
}

/// What [`Store::plan_cards`] does with a note's cards.
pub(crate) struct CardPlan<'a> {
    pub deck: &'a str,
    pub note: &'a str,
    /// The variants the note produces now, in card order.
    pub variants: Vec<String>,
    /// New-card positions by variant. With `reposition`, existing new cards
    /// move to these positions too (an import: new-card order follows the
    /// package).
    pub positions: BTreeMap<String, u32>,
    pub reposition: bool,
    /// Old variant → new variant: move scheduling and history
    /// (`card_remap`), then delete the old card.
    pub remap: BTreeMap<String, String>,
    /// The note is gone (removed or deleted): every card follows the
    /// removed-card rule.
    pub removed: bool,
}

/// What happened to the cards of a note, for previews and reports.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardChanges {
    pub new: Vec<String>,
    pub kept: Vec<String>,
    pub restored: Vec<String>,
    pub archived: Vec<String>,
    pub deleted: Vec<String>,
    /// `(old card, new card)` pairs that move scheduling and history.
    pub remapped: Vec<(String, String)>,
}

impl Store {
    /// The card records of a note, by variant.
    pub(crate) fn cards_of_note(
        &self,
        deck: &str,
        note: &str,
        cards: &crate::store::Records,
    ) -> BTreeMap<String, (RecordId, Record)> {
        let prefix = format!("{deck}:{note}:");
        cards
            .range(RecordId(prefix.clone().into_bytes())..)
            .take_while(|(id, _)| id.0.starts_with(prefix.as_bytes()))
            .map(|(id, r)| {
                (
                    schema::id_str(id)[prefix.len()..].to_string(),
                    (id.clone(), r.clone()),
                )
            })
            .collect()
    }

    pub(crate) fn answered(&self, card: &RecordId) -> Result<bool> {
        Ok(self.card_state(card)?.is_some_and(|s| s.answered))
    }

    /// The next new-card position in a deck: after every existing card.
    pub(crate) fn next_position(&self, deck: &str, cards: &crate::store::Records) -> u32 {
        let prefix = format!("{deck}:");
        cards
            .range(RecordId(prefix.clone().into_bytes())..)
            .take_while(|(id, _)| id.0.starts_with(prefix.as_bytes()))
            .map(|(id, r)| CardRecordView::from_record(id, r).position + 1)
            .max()
            .unwrap_or(0)
    }

    /// The card events that bring a note's cards in line with its variants
    /// (DECK §11 Cards): new cards, kept cards, archived cards restored,
    /// removed cards archived if answered and deleted if not.
    pub(crate) fn plan_cards(
        &self,
        plan: &CardPlan<'_>,
        cards: &crate::store::Records,
        out: &mut Vec<Body>,
    ) -> Result<CardChanges> {
        let existing = self.cards_of_note(plan.deck, plan.note, cards);
        let mut ch = CardChanges::default();
        let wanted: BTreeSet<&str> = if plan.removed {
            BTreeSet::new()
        } else {
            plan.variants.iter().map(String::as_str).collect()
        };
        let mut creates = Vec::new();
        let mut later = Vec::new();
        for v in &plan.variants {
            if plan.removed {
                break;
            }
            let id = schema::card_id(plan.deck, plan.note, v);
            let key = RecordKey::new(CARD, id.as_str());
            let pos = plan.positions.get(v).copied().unwrap_or(0);
            match existing.get(v) {
                None => {
                    creates.push(Body::RecordCreate {
                        key,
                        fields: model::card_fields(plan.deck, plan.note, v, pos),
                        tags: Vec::new(),
                    });
                    ch.new.push(id);
                }
                Some((_, rec)) => {
                    let view = CardRecordView::from_record(&key.id, rec);
                    if rec.status != Status::Live {
                        creates.push(inza_sync::builder::restore(&key, rec));
                        ch.restored.push(id.clone());
                    } else {
                        ch.kept.push(id.clone());
                    }
                    let unanswered = !self.answered(&key.id)?;
                    let move_it = (plan.reposition && view.position != pos && unanswered)
                        || rec.status == Status::Deleted;
                    if move_it
                        && let Some(b) = self.edit_body(&key, vec![(cf::POSITION, enc(&pos))])?
                    {
                        later.push(b);
                    }
                }
            }
        }
        out.extend(creates);
        out.extend(later);
        for (old, new) in &plan.remap {
            // An equal variant ID is the same card: it keeps its history
            // without a remap.
            if old == new || !wanted.contains(new.as_str()) {
                continue;
            }
            let old_id = schema::card_id(plan.deck, plan.note, old);
            if existing
                .get(old)
                .is_some_and(|(_, r)| r.status != Status::Deleted)
            {
                out.push(Body::CardRemap {
                    old: RecordId::from(old_id.as_str()),
                    new: RecordId::from(schema::card_id(plan.deck, plan.note, new)),
                });
                ch.remapped
                    .push((old_id, schema::card_id(plan.deck, plan.note, new)));
            }
        }
        for (v, (id, rec)) in &existing {
            if wanted.contains(v.as_str()) || rec.status != Status::Live {
                continue;
            }
            let key = RecordKey {
                rtype: CARD,
                id: id.clone(),
            };
            let remapped = plan
                .remap
                .get(v)
                .is_some_and(|n| wanted.contains(n.as_str()));
            if !remapped && self.answered(id)? {
                out.push(inza_sync::builder::archive(&key, rec));
                ch.archived.push(schema::id_str(id));
            } else {
                out.push(inza_sync::builder::delete(&key, rec));
                ch.deleted.push(schema::id_str(id));
            }
        }
        Ok(ch)
    }

    /// The asset map of a note: each media path gets its blob from `given`,
    /// else from `existing`, else from another note of the deck.
    pub(crate) fn resolve_assets(
        &self,
        deck_id: &str,
        n: &deck::Note,
        given: &Assets,
        existing: &Assets,
    ) -> Result<Assets> {
        let mut out = Assets::new();
        for src in note_media_srcs(n) {
            let a = match given.get(&src).or_else(|| existing.get(&src)) {
                Some(a) => a.clone(),
                None => self.asset_blob(deck_id, &src)?.ok_or_else(|| {
                    invalid(format!(
                        "asset `{src}` is unknown: store it with put_media and pass it in `assets`"
                    ))
                })?,
            };
            out.insert(src, a);
        }
        Ok(out)
    }

    /// Stores a media file, streamed from its source and checked against
    /// its info, and describes it (natural size for images).
    pub fn add_asset(&mut self, asset: &deck::PackageAsset) -> Result<AssetRef> {
        let info = &asset.info;
        self.atomically(|s| {
            s.store_blob_from(&info.sha256, info.size, MEDIA_PRESENT, |sink| {
                asset.copy_to(sink).map_err(Error::Io)
            })
        })?;
        Ok(AssetRef {
            sha256: info.sha256.clone(),
            width: info.image.map(|i| i.width),
            height: info.image.map(|i| i.height),
        })
    }

    fn check_note(n: &deck::Note) -> Result<()> {
        let problems = deck::validate_note(n, None);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Error::Deck(deck::Report { problems }))
        }
    }

    fn live_deck(&self, id: &str) -> Result<model::DeckView> {
        let d = self.deck(id)?;
        if d.status != model::RecordStatus::Live {
            return Err(invalid(format!("deck {id} is archived")));
        }
        Ok(d)
    }

    // ---- decks ----

    /// Creates an empty deck. Without an ID, one is generated.
    pub fn create_deck(&mut self, id: Option<&str>, title: &str) -> Result<String> {
        self.atomically(|store| {
            if title.trim().is_empty() {
                return Err(invalid("a deck needs a title"));
            }
            let id = match id {
                Some(i) => i.to_string(),
                None => format!("local/{}", store.random_hex(8)),
            };
            if store.record(&schema::deck_key(&id))?.is_some() {
                return Err(invalid(format!("deck {id} already exists")));
            }
            let m = deck::Manifest {
                id: id.clone(),
                title: title.to_string(),
                ..Default::default()
            };
            let body = Body::RecordCreate {
                key: schema::deck_key(&id),
                fields: model::deck_fields(&m, None, schema::DEFAULT_PRESET),
                tags: Vec::new(),
            };
            store.commit_undoable("Create deck", vec![body], false)?;
            Ok(id)
        })
    }

    pub fn edit_deck(&mut self, id: &str, e: &DeckEdit) -> Result<()> {
        self.atomically(|store| {
            store.deck(id)?;
            let mut ch = Vec::new();
            if let Some(t) = &e.title {
                if t.trim().is_empty() {
                    return Err(invalid("a deck needs a title"));
                }
                ch.push((df::TITLE, enc(t)));
            }
            for (f, v) in [
                (df::DESCRIPTION, &e.description),
                (df::LANGUAGE, &e.language),
                (df::LICENSE, &e.license),
            ] {
                if let Some(v) = v {
                    ch.push((f, crate::codec::enc_opt(v.as_ref())));
                }
            }
            if let Some(p) = &e.preset {
                ch.push((df::PRESET, enc(p)));
            }
            let key = schema::deck_key(id);
            let rec = store.record(&key)?.ok_or_else(|| not_found(id))?;
            let ch: Vec<_> = ch
                .into_iter()
                .filter(|(f, v)| rec.value(*f).unwrap_or(&NULL) != v.as_slice())
                .collect();
            if let Some(b) = store.edit_body(&key, ch)? {
                store.commit_undoable("Edit deck", vec![b], false)?;
            }
            Ok(())
        })
    }

    /// Deletes a deck with its notes. Answered cards are archived, the
    /// others deleted (DECK §11 Source of truth, Deletes). The notes are
    /// marked as deleted with the deck, so a re-import or a restore of the
    /// deck brings them back, unlike notes the learner deleted one by one.
    pub fn delete_deck(&mut self, id: &str) -> Result<()> {
        self.atomically(|store| {
            let bodies = store.delete_deck_bodies(id)?;
            store.commit_undoable("Delete deck", bodies, true)?;
            Ok(())
        })
    }

    pub(crate) fn delete_deck_bodies(&self, id: &str) -> Result<Vec<Body>> {
        let key = schema::deck_key(id);
        let rec = self
            .record(&key)?
            .filter(|r| r.status != Status::Deleted)
            .ok_or_else(|| not_found(id))?;
        let mut bodies = Vec::new();
        let cards = self.records(CARD)?;
        let prefix = format!("{id}:");
        for (nid, n) in self.records(NOTE)? {
            if !nid.0.starts_with(prefix.as_bytes()) || n.status == Status::Deleted {
                continue;
            }
            let (_, note) = schema::parse_note_id(&nid).unwrap_or_default();
            let plan = CardPlan {
                deck: id,
                note: &note,
                variants: Vec::new(),
                positions: BTreeMap::new(),
                reposition: false,
                remap: BTreeMap::new(),
                removed: true,
            };
            self.plan_cards(&plan, &cards, &mut bodies)?;
            let nkey = RecordKey {
                rtype: NOTE,
                id: nid.clone(),
            };
            bodies.extend(self.edit_body(&nkey, vec![(nf::DELETED_WITH_DECK, enc(&true))])?);
            bodies.push(inza_sync::builder::delete(&nkey, &n));
        }
        bodies.push(inza_sync::builder::delete(&key, &rec));
        Ok(bodies)
    }

    /// The events that bring back the notes that the delete of `deck`
    /// removed, with their cards at their old positions.
    pub(crate) fn restore_deck_notes(&self, deck: &str, out: &mut Vec<Body>) -> Result<()> {
        let cards = self.records(CARD)?;
        let prefix = format!("{deck}:");
        for (nid, rec) in self.records(NOTE)? {
            if !nid.0.starts_with(prefix.as_bytes())
                || rec.status != Status::Deleted
                || !deleted_with_deck(&rec)
            {
                continue;
            }
            let Some((_, note_id)) = schema::parse_note_id(&nid) else {
                continue;
            };
            let k = RecordKey {
                rtype: NOTE,
                id: nid.clone(),
            };
            let Ok(n) = model::note_from_fields(&note_id, &rec, &rec.tags) else {
                continue;
            };
            out.push(inza_sync::builder::restore(&k, &rec));
            out.extend(self.clear_deleted_with_deck(&k, &rec)?);
            let existing = self.cards_of_note(deck, &note_id, &cards);
            let mut next = self.next_position(deck, &cards);
            let positions = n
                .variant_ids()
                .into_iter()
                .map(|v| {
                    let p = match existing.get(&v) {
                        Some((id, r)) => CardRecordView::from_record(id, r).position,
                        None => {
                            next += 1;
                            next
                        }
                    };
                    (v, p)
                })
                .collect();
            let plan = CardPlan {
                deck,
                note: &note_id,
                variants: n.variant_ids(),
                positions,
                reposition: false,
                remap: BTreeMap::new(),
                removed: false,
            };
            self.plan_cards(&plan, &cards, out)?;
        }
        Ok(())
    }

    /// The edit that clears the deck-delete mark of a note being restored.
    pub(crate) fn clear_deleted_with_deck(
        &self,
        k: &RecordKey,
        rec: &Record,
    ) -> Result<Option<Body>> {
        if !deleted_with_deck(rec) {
            return Ok(None);
        }
        self.edit_body(k, vec![(nf::DELETED_WITH_DECK, NULL.to_vec())])
    }

    /// Archives a deck: it leaves study and counts; notes and cards are kept.
    pub fn archive_deck(&mut self, id: &str) -> Result<()> {
        self.atomically(|store| {
            let key = schema::deck_key(id);
            let rec = store.record(&key)?.ok_or_else(|| not_found(id))?;
            store.commit_undoable(
                "Archive deck",
                vec![inza_sync::builder::archive(&key, &rec)],
                false,
            )?;
            Ok(())
        })
    }

    /// Restores an archived deck, or a deleted one with the notes that its
    /// delete removed.
    pub fn restore_deck(&mut self, id: &str) -> Result<()> {
        self.atomically(|store| {
            let key = schema::deck_key(id);
            let rec = store.record(&key)?.ok_or_else(|| not_found(id))?;
            let mut bodies = vec![inza_sync::builder::restore(&key, &rec)];
            if rec.status == Status::Deleted {
                store.restore_deck_notes(id, &mut bodies)?;
            }
            let group = bodies.len() > 1;
            store.commit_undoable("Restore deck", bodies, group)?;
            Ok(())
        })
    }

    // ---- notes ----

    /// Creates a note in a deck. An empty `note.id` gets a generated ID. The
    /// note's cards are placed after the deck's existing cards.
    pub fn create_note(
        &mut self,
        deck_id: &str,
        mut n: deck::Note,
        assets: &Assets,
    ) -> Result<String> {
        self.atomically(|store| {
            store.live_deck(deck_id)?;
            if n.id.is_empty() {
                n.id = format!("n-{}", store.random_hex(8));
            }
            Self::check_note(&n)?;
            let key = schema::note_key(deck_id, &n.id);
            if store.record(&key)?.is_some() {
                return Err(invalid(format!(
                    "note {} already exists in deck {deck_id} (a deleted note keeps its ID)",
                    n.id
                )));
            }
            let assets = store.resolve_assets(deck_id, &n, assets, &Assets::new())?;
            let mut fields: Vec<_> = model::note_content_fields(&n).into_iter().collect();
            fields.push((nf::ASSETS, model::encode_assets(&assets)));
            let mut tags = n.tags.clone();
            tags.sort();
            tags.dedup();
            let mut bodies = vec![Body::RecordCreate {
                key: key.clone(),
                fields,
                tags,
            }];
            let cards = store.records(CARD)?;
            let start = store.next_position(deck_id, &cards);
            let variants = n.variant_ids();
            let positions = variants
                .iter()
                .enumerate()
                .map(|(i, v)| (v.clone(), start + i as u32))
                .collect();
            let plan = CardPlan {
                deck: deck_id,
                note: &n.id,
                variants,
                positions,
                reposition: false,
                remap: BTreeMap::new(),
                removed: false,
            };
            store.plan_cards(&plan, &cards, &mut bodies)?;
            store.commit_undoable("Add note", bodies, true)?;
            Ok(schema::id_str(&key.id))
        })
    }

    /// Replaces a note's content and tags (a learner edit). New variants get
    /// cards; removed variants follow the card rules. When the note type
    /// changes, `remap` maps old variants to new ones; without an entry,
    /// equal variant IDs map to each other.
    pub fn edit_note(
        &mut self,
        key: &str,
        mut n: deck::Note,
        assets: &Assets,
        remap: &BTreeMap<String, String>,
    ) -> Result<CardChanges> {
        self.atomically(|store| {
            let k = RecordKey::new(NOTE, key);
            let rec = store
                .record(&k)?
                .ok_or_else(|| not_found(format!("note {key}")))?;
            if rec.status == Status::Deleted {
                return Err(invalid(format!("note {key} is deleted")));
            }
            let (deck_id, note_id) =
                schema::parse_note_id(&k.id).ok_or_else(|| invalid("note key"))?;
            n.id = note_id.clone();
            Self::check_note(&n)?;
            let old = model::note_from_fields(&note_id, &rec, &rec.tags)?;
            let existing = model::decode_assets(rec.value(nf::ASSETS));
            let assets = store.resolve_assets(&deck_id, &n, assets, &existing)?;
            let mut changes = model::content_changes(&rec, &model::note_content_fields(&n));
            if assets != existing {
                changes.push((nf::ASSETS, model::encode_assets(&assets)));
            }
            let mut bodies = Vec::new();
            bodies.extend(store.edit_body(&k, changes)?);
            let new_tags: BTreeSet<String> = n.tags.iter().cloned().collect();
            let add: Vec<String> = new_tags.difference(&rec.tags).cloned().collect();
            let remove: Vec<String> = rec.tags.difference(&new_tags).cloned().collect();
            if !add.is_empty() || !remove.is_empty() {
                bodies.push(Body::TagsChange {
                    key: k.clone(),
                    add,
                    remove,
                });
            }
            let ch = if rec.status == Status::Live {
                let remap = if old.note_type() != n.note_type() {
                    remap.clone()
                } else {
                    BTreeMap::new()
                };
                store.plan_note_cards(&deck_id, &note_id, n.variant_ids(), remap, &mut bodies)?
            } else {
                CardChanges::default()
            };
            store.commit_undoable("Edit note", bodies, true)?;
            Ok(ch)
        })
    }

    /// Deletes a note. Inza keeps its ID (a tombstone), so a later import
    /// does not add it back without asking; answered cards are archived.
    pub fn delete_note(&mut self, key: &str) -> Result<CardChanges> {
        self.remove_note(key, Status::Deleted, "Delete note")
    }

    /// Moves a note to the deck's archive with its last content.
    pub fn archive_note(&mut self, key: &str) -> Result<CardChanges> {
        self.remove_note(key, Status::Archived, "Archive note")
    }

    fn remove_note(&mut self, key: &str, to: Status, label: &str) -> Result<CardChanges> {
        self.atomically(|store| {
            let k = RecordKey::new(NOTE, key);
            let rec = store
                .record(&k)?
                .filter(|r| r.status != Status::Deleted)
                .ok_or_else(|| not_found(format!("note {key}")))?;
            let (deck_id, note_id) =
                schema::parse_note_id(&k.id).ok_or_else(|| invalid("note key"))?;
            let mut bodies = Vec::new();
            let ch = store.plan_removed_cards(&deck_id, &note_id, &mut bodies)?;
            bodies.push(match to {
                Status::Deleted => inza_sync::builder::delete(&k, &rec),
                _ => inza_sync::builder::archive(&k, &rec),
            });
            store.commit_undoable(label, bodies, true)?;
            Ok(ch)
        })
    }

    /// Restores an archived (or deleted) note; its cards come back with
    /// their scheduling and history.
    pub fn restore_note(&mut self, key: &str) -> Result<CardChanges> {
        self.atomically(|store| {
            let k = RecordKey::new(NOTE, key);
            let rec = store
                .record(&k)?
                .ok_or_else(|| not_found(format!("note {key}")))?;
            let (deck_id, note_id) =
                schema::parse_note_id(&k.id).ok_or_else(|| invalid("note key"))?;
            let n = model::note_from_fields(&note_id, &rec, &rec.tags)?;
            let mut bodies = vec![inza_sync::builder::restore(&k, &rec)];
            bodies.extend(store.clear_deleted_with_deck(&k, &rec)?);
            // DECK §11: a note restored from the archive behaves as a kept
            // note, so a later import does not ask about it again.
            if rec.value(nf::BASE).is_some_and(|v| !crate::codec::is_null(v)) {
                bodies.extend(store.edit_body(&k, vec![(nf::KEEP, enc(&true))])?);
            }
            let ch = store.plan_note_cards(
                &deck_id,
                &note_id,
                n.variant_ids(),
                BTreeMap::new(),
                &mut bodies,
            )?;
            store.commit_undoable("Restore note", bodies, true)?;
            Ok(ch)
        })
    }

    /// The card events that give a live note exactly the cards of
    /// `variants`: new cards go after the deck's existing cards.
    pub(crate) fn plan_note_cards(
        &self,
        deck: &str,
        note: &str,
        variants: Vec<String>,
        remap: BTreeMap<String, String>,
        out: &mut Vec<Body>,
    ) -> Result<CardChanges> {
        let cards = self.records(CARD)?;
        let start = self.next_position(deck, &cards);
        let positions = variants
            .iter()
            .enumerate()
            .map(|(i, v)| (v.clone(), start + i as u32))
            .collect();
        let plan = CardPlan {
            deck,
            note,
            variants,
            positions,
            reposition: false,
            remap,
            removed: false,
        };
        self.plan_cards(&plan, &cards, out)
    }

    /// The card events that remove every card of a note (DECK §11 Cards):
    /// answered cards are archived, the others deleted.
    pub(crate) fn plan_removed_cards(
        &self,
        deck: &str,
        note: &str,
        out: &mut Vec<Body>,
    ) -> Result<CardChanges> {
        let plan = CardPlan {
            deck,
            note,
            variants: Vec::new(),
            positions: BTreeMap::new(),
            reposition: false,
            remap: BTreeMap::new(),
            removed: true,
        };
        self.plan_cards(&plan, &self.records(CARD)?, out)
    }

    // ---- tags ----

    /// Adds and removes tags on notes (sets: never a conflict, §4).
    pub fn change_tags(
        &mut self,
        note_keys: &[String],
        add: &[String],
        remove: &[String],
    ) -> Result<()> {
        self.atomically(|store| {
            let mut bodies = Vec::new();
            for key in note_keys {
                let k = RecordKey::new(NOTE, key.as_str());
                let rec = store
                    .record(&k)?
                    .ok_or_else(|| not_found(format!("note {key}")))?;
                let a: Vec<String> = add
                    .iter()
                    .filter(|t| !rec.tags.contains(*t))
                    .cloned()
                    .collect();
                let r: Vec<String> = remove
                    .iter()
                    .filter(|t| rec.tags.contains(*t) && !add.contains(t))
                    .cloned()
                    .collect();
                if !a.is_empty() || !r.is_empty() {
                    bodies.push(Body::TagsChange {
                        key: k,
                        add: a,
                        remove: r,
                    });
                }
            }
            store.commit_undoable("Change tags", bodies, true)?;
            Ok(())
        })
    }

    /// Renames a tag and its children (`jlpt` → `japanese/jlpt` renames
    /// `jlpt/n5` too).
    pub fn rename_tag(&mut self, from: &str, to: &str) -> Result<usize> {
        self.atomically(|store| {
            let mut bodies = Vec::new();
            for (id, rec) in store.records(NOTE)? {
                if rec.status == Status::Deleted {
                    continue;
                }
                let mut add = Vec::new();
                let mut remove = Vec::new();
                for t in &rec.tags {
                    let renamed = if t == from {
                        Some(to.to_string())
                    } else {
                        t.strip_prefix(from)
                            .and_then(|rest| rest.strip_prefix('/'))
                            .map(|rest| format!("{to}/{rest}"))
                    };
                    if let Some(n) = renamed {
                        remove.push(t.clone());
                        if !rec.tags.contains(&n) {
                            add.push(n);
                        }
                    }
                }
                if !remove.is_empty() {
                    bodies.push(Body::TagsChange {
                        key: RecordKey { rtype: NOTE, id },
                        add,
                        remove,
                    });
                }
            }
            let n = bodies.len();
            store.commit_undoable("Rename tag", bodies, true)?;
            Ok(n)
        })
    }

    /// Every tag on live notes with its note count, sorted.
    pub fn tags(&self) -> Result<Vec<(String, u32)>> {
        Ok(self.index()?.tag_counts().into_iter().collect())
    }

    // ---- settings ----

    /// Stores the per-user settings (day boundary, timezone, limits, ...).
    pub fn set_user_settings(&mut self, u: &UserSettingsView) -> Result<()> {
        self.atomically(|store| {
            let key = RecordKey::new(USER, schema::USER_ID);
            let body = match store.record(&key)? {
                None => Body::RecordCreate {
                    key,
                    fields: model::user_fields(u),
                    tags: Vec::new(),
                },
                Some(rec) => {
                    let ch: Vec<_> = model::user_fields(u)
                        .into_iter()
                        .filter(|(f, v)| rec.value(*f) != Some(v.as_slice()))
                        .collect();
                    match store.edit_body(&key, ch)? {
                        Some(b) => b,
                        None => return Ok(()),
                    }
                }
            };
            store.commit_undoable("Change settings", vec![body], false)?;
            Ok(())
        })
    }

    /// Stores a preset's options (not its FSRS parameters, see
    /// [`Store::set_fsrs_params`]).
    pub fn set_preset(&mut self, p: &PresetView) -> Result<()> {
        self.atomically(|store| {
            let key = RecordKey::new(PRESET, p.id.as_str());
            let body = match store.record(&key)? {
                None => Body::RecordCreate {
                    key,
                    fields: model::preset_fields(p),
                    tags: Vec::new(),
                },
                Some(rec) => {
                    let ch: Vec<_> = model::preset_fields(p)
                        .into_iter()
                        .filter(|(f, v)| rec.value(*f) != Some(v.as_slice()))
                        .collect();
                    match store.edit_body(&key, ch)? {
                        Some(b) => b,
                        None => return Ok(()),
                    }
                }
            };
            store.commit_undoable("Change deck options", vec![body], false)?;
            Ok(())
        })
    }

    /// Stores FSRS parameters for a preset (`fsrs_params_set`, with the
    /// pinned fsrs-rs version).
    pub fn set_fsrs_params(&mut self, preset: &str, params: &[f32]) -> Result<()> {
        let body = Body::FsrsParamsSet {
            preset: RecordId::from(preset),
            params: enc(params),
            fsrs_version: inza_sched::FSRS_VERSION.to_string(),
        };
        self.commit(vec![body], false)?;
        Ok(())
    }

    /// The learner's display names of a note type and its fields.
    pub fn note_type_names(&self, note_type: &str) -> Result<(String, BTreeMap<String, String>)> {
        let rec = self.record(&RecordKey::new(NOTE_TYPE, note_type))?;
        let name = rec.as_ref().and_then(|r| {
            crate::codec::dec_opt::<String>(r.value(schema::note_type::NAME))
                .ok()
                .flatten()
        });
        let fields = rec
            .as_ref()
            .and_then(|r| {
                crate::codec::dec_opt::<BTreeMap<String, String>>(
                    r.value(schema::note_type::FIELD_NAMES),
                )
                .ok()
                .flatten()
            })
            .unwrap_or_default();
        Ok((name.unwrap_or_else(|| note_type.replace('_', " ")), fields))
    }

    /// Renames a note type or its fields for display (a `record_edit` on the
    /// note type record; never a schema change).
    pub fn set_note_type_names(
        &mut self,
        note_type: &str,
        name: &str,
        fields: &BTreeMap<String, String>,
    ) -> Result<()> {
        self.atomically(|store| {
            deck::NoteType::parse(note_type)
                .ok_or_else(|| invalid(format!("unknown note type {note_type}")))?;
            let key = RecordKey::new(NOTE_TYPE, note_type);
            let vals = vec![
                (schema::note_type::NAME, enc(name)),
                (schema::note_type::FIELD_NAMES, enc(fields)),
            ];
            let body = match store.record(&key)? {
                None => Body::RecordCreate {
                    key,
                    fields: vals,
                    tags: Vec::new(),
                },
                Some(_) => match store.edit_body(&key, vals)? {
                    Some(b) => b,
                    None => return Ok(()),
                },
            };
            store.commit(vec![body], false)?;
            Ok(())
        })
    }

    /// Notes of a deck, live (and archived), in new-card order.
    pub fn deck_notes(
        &self,
        deck_id: &str,
        include_archived: bool,
    ) -> Result<Vec<model::NoteView>> {
        Ok(self
            .note_page(&NoteQuery {
                deck: deck_id.to_string(),
                include_archived,
                ..NoteQuery::default()
            })?
            .notes)
    }

    /// One page of a deck's notes, in new-card order: by the first
    /// position of a note's cards, then by note ID. The order and the tags
    /// come from the study index; only the notes of the page are read.
    pub fn note_page(&self, q: &NoteQuery) -> Result<NotePage> {
        let keys: Vec<String> = {
            let ix = self.index()?;
            let mut first: BTreeMap<&str, u32> = BTreeMap::new();
            for c in ix.deck_cards(&q.deck) {
                let e = first.entry(&c.queue.note_id).or_insert(u32::MAX);
                *e = (*e).min(c.position);
            }
            let mut notes: Vec<(u32, &str)> = ix
                .deck_notes(&q.deck)
                .filter(|&(_, status, tags)| {
                    let shown = match status {
                        Status::Live => true,
                        Status::Archived => q.include_archived,
                        Status::Deleted => false,
                    };
                    shown && inza_sched::matches_tag_filter(tags, &q.tags)
                })
                .map(|(key, _, _)| (first.get(key).copied(), key))
                .map(|(pos, key)| match pos {
                    Some(p) => Ok((p, key)),
                    // All its cards are deleted (an archived note's
                    // unanswered cards): their records keep the position.
                    None => Ok((
                        self.note_cards(key)?
                            .iter()
                            .map(|c| c.position)
                            .min()
                            .unwrap_or(u32::MAX),
                        key,
                    )),
                })
                .collect::<Result<_>>()?;
            notes.sort_unstable();
            notes.into_iter().map(|(_, k)| k.to_string()).collect()
        };
        let limit = match q.limit {
            0 => usize::MAX,
            n => n as usize,
        };
        let notes = self.reading(|| {
            keys.iter()
                .skip(q.offset as usize)
                .take(limit)
                .map(|k| self.note(k))
                .collect()
        })?;
        Ok(NotePage {
            total: keys.len() as u32,
            notes,
        })
    }

    pub(crate) fn deck_records_exist(&self, id: &str) -> Result<Option<Record>> {
        self.record(&RecordKey::new(DECK, id))
    }
}

/// The note's tombstone comes from a deck delete.
pub(crate) fn deleted_with_deck(rec: &Record) -> bool {
    crate::codec::dec_opt::<bool>(rec.value(nf::DELETED_WITH_DECK))
        .ok()
        .flatten()
        .unwrap_or(false)
}
