//! Import and update (DECK_DESIGN §11): prepare → preview → apply.
//!
//! [`prepare`] reads and validates a whole package and hashes its notes and
//! assets; nothing is written. [`Store::preview_import`] compares it with
//! the stored deck under the learner's choices. [`Store::apply_import`]
//! writes everything as one sync group, in one SQLite transaction (§5.3),
//! so there is never a half-updated deck. Preview and apply run the same
//! planner, so the preview is exactly what apply writes.
//!
//! An import never changes scheduling or review history: it only creates,
//! edits, archives, restores, and deletes records, and moves history with
//! `card_remap` for renames and note type changes.

use std::collections::{BTreeMap, BTreeSet};

use inza_deck as deck;
use inza_sync::event::Body;
use inza_sync::record::Record;
use inza_sync::types::{FieldId, RecordId, RecordKey, Status};
use serde::{Deserialize, Serialize};

use crate::codec::{self, NULL, dec_opt, enc};
use crate::error::{Error, Result, invalid, not_found};
use crate::model::{self, AssetRef, Assets, CardRecordView, DeckView};
use crate::ops::{CardChanges, CardPlan, note_media_srcs};
use crate::schema::{self, CARD, DECK, NOTE, card as cf, deck as df, note as nf};
use crate::store::{Records, Store};

/// One asset of a prepared package.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreparedAsset {
    pub sha256: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Where the bytes are: [`Store::apply_import`] streams them from
    /// there into the store. `None` only for an asset built by hand.
    #[serde(skip)]
    pub source: Option<deck::AssetSource>,
}

/// A note of a prepared package.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedNote {
    pub note: deck::Note,
    /// `inza_deck::note_field_hashes`: the base of the next import.
    pub field_hashes: BTreeMap<String, String>,
    /// `inza_deck::note_hash`: rename detection.
    pub content_hash: String,
}

/// A validated, hashed package. Nothing is written yet.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedImport {
    pub manifest: deck::Manifest,
    /// Notes in load order.
    pub notes: Vec<PreparedNote>,
    pub assets: BTreeMap<String, PreparedAsset>,
    /// New-card position of each card, by `(note id, variant id)`.
    pub positions: BTreeMap<(String, String), u32>,
}

/// Prepare: reads the whole package, validates every note and asset, and
/// hashes note content and asset bytes. Problems are all listed. The
/// files are copied; [`prepare_files`] takes them.
pub fn prepare(files: &deck::Files) -> Result<PreparedImport> {
    prepare_files(files.clone())
}

/// [`prepare`] of files that it takes, so asset bytes are not copied.
/// The package has the size limits of a ZIP
/// ([`deck::MAX_FILE_BYTES`], [`deck::MAX_PACKAGE_BYTES`]).
pub fn prepare_files(files: deck::Files) -> Result<PreparedImport> {
    Ok(prepared(deck::scan_files(files)?))
}

/// Prepare from a ZIP file in memory that it takes. Assets stay compressed
/// in it until [`Store::apply_import`] streams them into the store.
pub fn prepare_zip_bytes(bytes: Vec<u8>) -> Result<PreparedImport> {
    Ok(prepared(deck::scan_zip(bytes)?))
}

/// Prepare from a directory or ZIP path. Assets are read once here (for
/// their hash and size) and again by [`Store::apply_import`], which checks
/// that they did not change; they are never all in memory.
#[cfg(not(target_arch = "wasm32"))]
pub fn prepare_path(path: impl AsRef<std::path::Path>) -> Result<PreparedImport> {
    Ok(prepared(deck::scan_path(path)?))
}

fn prepared(scan: deck::ScannedPackage) -> PreparedImport {
    let package = scan.package;
    let mut positions = BTreeMap::new();
    for (i, c) in package.cards().into_iter().enumerate() {
        positions.insert((c.note_id, c.variant_id), i as u32);
    }
    let notes = package
        .notes()
        .map(|n| PreparedNote {
            field_hashes: deck::note_field_hashes(n),
            content_hash: deck::note_hash(n),
            note: n.clone(),
        })
        .collect();
    let assets = scan
        .assets
        .into_iter()
        .map(|(p, a)| {
            (
                p,
                PreparedAsset {
                    sha256: a.info.sha256,
                    size: a.info.size,
                    width: a.info.image.map(|i| i.width),
                    height: a.info.image.map(|i| i.height),
                    source: Some(a.source),
                },
            )
        })
        .collect();
    PreparedImport {
        manifest: package.manifest,
        notes,
        assets,
        positions,
    }
}

/// Which stored deck the package goes to (DECK §11 Deck matching).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DeckTarget {
    /// The preview's default.
    #[default]
    Auto,
    /// Update this stored deck; without an ID, the deck that matches the
    /// package (the preview's first candidate, or a deleted deck with the
    /// package's ID).
    Update {
        #[serde(default)]
        deck_id: Option<String>,
    },
    /// Import as a separate deck (with this ID, or a generated one).
    Separate {
        #[serde(default)]
        deck_id: Option<String>,
    },
}

/// Learner version or package version.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pick {
    #[default]
    Learner,
    Package,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingChoice {
    #[default]
    Keep,
    Remove,
}

/// The learner's choices. Everything has the default of DECK §11.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportChoices {
    pub target: DeckTarget,
    /// Per note, per field (`prompt`, `masks/acl`, ...; `*` for a whole-note
    /// conflict): which version to keep.
    pub conflicts: BTreeMap<String, BTreeMap<String, Pick>>,
    /// Per note: every conflict of the note.
    pub note_conflicts: BTreeMap<String, Pick>,
    /// Every conflict at once.
    pub all_conflicts: Option<Pick>,
    /// Per deck field (`title`, `description`, `language`, `license`).
    pub deck_conflicts: BTreeMap<String, Pick>,
    /// Notes missing from the package.
    pub missing: BTreeMap<String, MissingChoice>,
    pub all_missing: Option<MissingChoice>,
    /// Added note IDs whose possible rename the learner rejects.
    pub rejected_renames: BTreeSet<String>,
    /// Note type changes: per note, old variant → new variant.
    pub type_maps: BTreeMap<String, BTreeMap<String, String>>,
    /// Notes the learner deleted that the package contains: restore them.
    pub restore_deleted: BTreeSet<String>,
}

impl ImportChoices {
    fn conflict(&self, note: &str, field: &str) -> Pick {
        self.conflicts
            .get(note)
            .and_then(|m| m.get(field))
            .copied()
            .or_else(|| self.note_conflicts.get(note).copied())
            .or(self.all_conflicts)
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetMode {
    /// A new deck.
    New,
    Update,
    Separate,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TargetPreview {
    pub deck_id: String,
    pub mode: TargetMode,
    /// What `Auto` chooses.
    pub default_mode: TargetMode,
    /// Stored decks with this package ID (by ID or remembered package ID).
    pub candidates: Vec<DeckView>,
    /// The package title differs from the matching deck's title: the decks
    /// may be unrelated.
    pub title_differs: bool,
}

/// A conflict between a learner edit and the package, side by side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FieldConflict {
    /// `prompt`, `masks/acl`, ... or `*` for the whole note.
    pub field: String,
    /// The version of the last import (null: unknown or absent).
    #[serde(default)]
    pub base: serde_json::Value,
    pub learner: serde_json::Value,
    pub package: serde_json::Value,
    pub chosen: Pick,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypeChange {
    pub from: String,
    pub to: String,
    pub old_cards: Vec<String>,
    pub new_cards: Vec<String>,
    /// Old variant → new variant (default: equal variant IDs).
    pub mapping: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteUpdate {
    pub note_id: String,
    /// Fields that take the package version.
    pub package_fields: Vec<String>,
    pub tags_added: Vec<String>,
    pub tags_removed: Vec<String>,
    pub conflicts: Vec<FieldConflict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_change: Option<TypeChange>,
    /// The note was archived (removed by an earlier import) or deleted,
    /// and comes back.
    pub restored: bool,
    /// `personal` was empty and is filled from the package.
    pub personal_filled: bool,
    /// The merged note broke a format rule, so the learner version is kept.
    pub merge_invalid: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MissingNote {
    pub note_id: String,
    /// Keep was chosen in an earlier import; not asked again.
    pub remembered: bool,
    pub choice: MissingChoice,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rename {
    pub old_note: String,
    pub new_note: String,
    pub accepted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetChange {
    pub path: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetChanges {
    pub added: Vec<AssetChange>,
    pub replaced: Vec<AssetChange>,
    pub removed: Vec<AssetChange>,
}

/// What an import will do (DECK §11 Preview).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportPreview {
    pub package_id: String,
    pub title: String,
    pub target: TargetPreview,
    pub added: Vec<String>,
    pub updated: Vec<NoteUpdate>,
    /// Notes with no content change (maybe a new position).
    pub unchanged: Vec<String>,
    /// Notes the learner created with an ID the package uses: one whole-note
    /// conflict each.
    pub learner_created: Vec<NoteUpdate>,
    pub missing: Vec<MissingNote>,
    /// Notes the learner deleted that the package contains again, whatever
    /// the choice: those in `ImportChoices::restore_deleted` are also in
    /// `updated` (restored).
    pub deleted: Vec<String>,
    pub renames: Vec<Rename>,
    pub cards: CardChanges,
    pub assets: AssetChanges,
    /// Deck metadata fields that take the package version.
    pub deck_fields: Vec<String>,
    /// Deck metadata fields that the learner and the package both changed.
    #[serde(default)]
    pub deck_conflicts: Vec<FieldConflict>,
    /// The number of sync events apply writes, in one group.
    pub events: usize,
}

/// The result of an apply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    pub deck_id: String,
    pub preview: ImportPreview,
}

struct Stored {
    rec: Record,
    note: Option<deck::Note>,
}

fn tags_set(t: &[String]) -> BTreeSet<String> {
    t.iter().cloned().collect()
}

fn fid(name: &str) -> Option<FieldId> {
    schema::field_id(name)
}

fn json_of(fields: &BTreeMap<FieldId, Vec<u8>>, name: &str) -> serde_json::Value {
    let Some(f) = fid(name) else {
        return serde_json::Value::Null;
    };
    let v = fields
        .get(&f)
        .map(|v| model::value_json(v))
        .unwrap_or(serde_json::Value::Null);
    if f >= nf::MASK_START {
        // `[id, mask]` → the mask.
        return v.get(1).cloned().unwrap_or(serde_json::Value::Null);
    }
    v
}

fn mask_ids(fields: &BTreeMap<FieldId, Vec<u8>>) -> Vec<String> {
    fields
        .range(nf::MASK_START..)
        .filter_map(|(_, v)| codec::dec::<(String, Option<deck::Mask>)>(v).ok())
        .filter(|(_, m)| m.is_some())
        .map(|(id, _)| id)
        .collect()
}

/// Package mask order first, then masks only the learner has.
fn merged_mask_order(pkg: &deck::Note, stored: &deck::Note, present: &[String]) -> Vec<String> {
    let order = |n: &deck::Note| match &n.body {
        deck::NoteBody::Occlusion(o) => o.masks.iter().map(|m| m.id.clone()).collect(),
        _ => Vec::new(),
    };
    let mut out: Vec<String> = order(pkg)
        .into_iter()
        .filter(|m| present.contains(m))
        .collect();
    for m in order(stored).into_iter().chain(present.iter().cloned()) {
        if present.contains(&m) && !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// The asset map of a note after an import: package bytes for paths the
/// package has, else the stored blob.
fn import_assets(n: &deck::Note, prepared: &PreparedImport, existing: &Assets) -> Assets {
    let mut out = Assets::new();
    for src in note_media_srcs(n) {
        if let Some(a) = prepared.assets.get(&src) {
            out.insert(
                src,
                AssetRef {
                    sha256: a.sha256.clone(),
                    width: a.width,
                    height: a.height,
                },
            );
        } else if let Some(a) = existing.get(&src) {
            out.insert(src, a.clone());
        }
    }
    out
}

/// A note's base content is kept up to this size; a larger one is left
/// out, so that a note near the event limit still imports.
const MAX_BASE_CONTENT: usize = 64 * 1024;

/// The bookkeeping of the last import: field hashes, tags, type, and the
/// content (`content`: [`model::note_content_fields`] of the package note),
/// so a later preview can show what each side changed (DECK §11).
fn base_fields(p: &PreparedNote, content: &BTreeMap<FieldId, Vec<u8>>) -> Vec<(FieldId, Vec<u8>)> {
    let mut tags = p.note.tags.clone();
    tags.sort();
    let base: BTreeMap<&str, ciborium::Value> = p
        .field_hashes
        .keys()
        .filter_map(|name| {
            let v = content.get(&fid(name)?).filter(|v| !codec::is_null(v))?;
            Some((name.as_str(), ciborium::Value::Bytes(v.clone())))
        })
        .collect();
    let size: usize = base
        .values()
        .map(|v| v.as_bytes().map_or(0, Vec::len))
        .sum();
    vec![
        (nf::BASE, enc(&p.field_hashes)),
        (nf::BASE_TAGS, enc(&tags)),
        (nf::BASE_TYPE, enc(p.note.note_type().as_str())),
        (
            nf::BASE_CONTENT,
            if size <= MAX_BASE_CONTENT {
                enc(&base)
            } else {
                NULL.to_vec()
            },
        ),
    ]
}

/// The base content's fields, by field ID ([`base_fields`]).
fn base_content(rec: &Record) -> Result<BTreeMap<FieldId, Vec<u8>>> {
    let m: Option<BTreeMap<String, ciborium::Value>> = dec_opt(rec.value(nf::BASE_CONTENT))?;
    Ok(m.unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| Some((fid(&k)?, v.into_bytes().ok()?)))
        .collect())
}

impl Store {
    /// Preview: what [`Store::apply_import`] with these choices writes.
    pub fn preview_import(
        &mut self,
        prepared: &PreparedImport,
        choices: &ImportChoices,
    ) -> Result<ImportPreview> {
        Ok(self.plan_import(prepared, choices)?.0)
    }

    /// Apply: writes the import as one sync group in one transaction.
    pub fn apply_import(
        &mut self,
        prepared: &PreparedImport,
        choices: &ImportChoices,
    ) -> Result<ImportReport> {
        // Plan in the write transaction, so that no commit of another
        // connection (a second import, an edit) falls between the plan and
        // its commit.
        self.atomically(|s| s.apply_planned(prepared, choices))
    }

    fn apply_planned(
        &mut self,
        prepared: &PreparedImport,
        choices: &ImportChoices,
    ) -> Result<ImportReport> {
        let (preview, bodies) = self.plan_import(prepared, choices)?;
        let mut used = BTreeSet::new();
        for b in &bodies {
            let fields: Vec<&Vec<u8>> = match b {
                Body::RecordCreate { key, fields, .. } if key.rtype == NOTE => fields
                    .iter()
                    .filter(|(f, _)| *f == nf::ASSETS)
                    .map(|(_, v)| v)
                    .collect(),
                Body::RecordEdit { key, fields, .. } if key.rtype == NOTE => fields
                    .iter()
                    .filter(|c| c.field == nf::ASSETS)
                    .map(|c| &c.value)
                    .collect(),
                _ => Vec::new(),
            };
            for v in fields {
                used.extend(
                    model::decode_assets(Some(v))
                        .into_values()
                        .map(|a| a.sha256),
                );
            }
        }
        for (path, a) in &prepared.assets {
            if used.remove(&a.sha256) {
                self.store_asset(path, a)?;
            }
        }
        if !self.commit(bodies, true)?.is_empty() {
            self.push_undo_stop("Import")?;
        }
        Ok(ImportReport {
            deck_id: preview.target.deck_id.clone(),
            preview,
        })
    }

    fn target(
        &mut self,
        prepared: &PreparedImport,
        choices: &ImportChoices,
    ) -> Result<(TargetPreview, Option<Record>)> {
        let pkg = &prepared.manifest.id;
        let decks = self.records(DECK)?;
        let mut candidates: Vec<DeckView> = decks
            .iter()
            .filter(|(_, r)| r.status != Status::Deleted)
            .map(|(id, r)| DeckView::from_record(id, r))
            .filter(|d| d.id == *pkg || d.package_id.as_deref() == Some(pkg.as_str()))
            .collect();
        candidates.sort_by_key(|d| (d.id != *pkg, d.id.clone()));
        // The deck to update by default: the first candidate with the
        // package's title (a separate deck made by an earlier import), else
        // the first candidate.
        let same_title = |d: &DeckView| d.title.trim() == prepared.manifest.title.trim();
        let first = candidates
            .iter()
            .find(|d| same_title(d))
            .or(candidates.first())
            .cloned();
        let title_differs = first.as_ref().is_some_and(|d| !same_title(d));
        let default_mode = match &first {
            None => TargetMode::New,
            Some(_) if title_differs => TargetMode::Separate,
            Some(_) => TargetMode::Update,
        };
        let free = |s: &Self, id: &str| -> Result<bool> { Ok(s.deck_records_exist(id)?.is_none()) };
        let separate_id = |s: &Self, want: Option<&String>| -> Result<String> {
            if let Some(w) = want {
                if deck::check_id(w).is_err() || !free(s, w)? {
                    return Err(invalid(format!("deck ID `{w}` is taken or invalid")));
                }
                return Ok(w.clone());
            }
            if free(s, pkg)? {
                return Ok(pkg.clone());
            }
            for n in 2.. {
                let id = format!("{pkg}~{n}");
                if free(s, &id)? {
                    return Ok(id);
                }
            }
            unreachable!()
        };
        let (deck_id, mode) = match (&choices.target, &first) {
            (DeckTarget::Update { deck_id: Some(id) }, _) => {
                // A deleted deck can be updated too: the update restores it.
                if self.record(&schema::deck_key(id))?.is_none() {
                    return Err(not_found(format!("deck {id}")));
                }
                (id.clone(), TargetMode::Update)
            }
            (DeckTarget::Update { deck_id: None }, Some(d)) => (d.id.clone(), TargetMode::Update),
            (DeckTarget::Update { deck_id: None }, None) => {
                match decks.get(&RecordId::from(pkg.as_str())) {
                    Some(r) if r.status == Status::Deleted => (pkg.clone(), TargetMode::Update),
                    _ => {
                        return Err(not_found(format!(
                            "a deck to update with the package ID `{pkg}`"
                        )));
                    }
                }
            }
            (DeckTarget::Separate { deck_id }, _) => {
                (separate_id(self, deck_id.as_ref())?, TargetMode::Separate)
            }
            (DeckTarget::Auto, Some(d)) if default_mode == TargetMode::Update => {
                (d.id.clone(), TargetMode::Update)
            }
            (DeckTarget::Auto, Some(_)) => (separate_id(self, None)?, TargetMode::Separate),
            (DeckTarget::Auto, None) => {
                // A deck that the learner deleted is restored and updated:
                // the notes that its delete removed come back; notes the
                // learner deleted one by one stay deleted unless restored.
                match decks.get(&RecordId::from(pkg.as_str())) {
                    Some(r) if r.status == Status::Deleted => (pkg.clone(), TargetMode::Update),
                    _ => (separate_id(self, None)?, TargetMode::New),
                }
            }
        };
        let existing = match mode {
            TargetMode::Update => self.deck_records_exist(&deck_id)?,
            _ => None,
        };
        Ok((
            TargetPreview {
                deck_id,
                mode,
                default_mode,
                candidates,
                title_differs,
            },
            existing,
        ))
    }

    fn deck_bodies(
        &self,
        prepared: &PreparedImport,
        t: &TargetPreview,
        existing: Option<&Record>,
        choices: &ImportChoices,
        out: &mut Vec<Body>,
    ) -> Result<(Vec<String>, Vec<FieldConflict>)> {
        let m = &prepared.manifest;
        let key = schema::deck_key(&t.deck_id);
        let base = enc(&(&m.title, &m.description, &m.language, &m.license));
        let Some(rec) = existing else {
            let mut fields = model::deck_fields(m, Some(&m.id), schema::DEFAULT_PRESET);
            fields.push((df::BASE_MANIFEST, base));
            out.push(Body::RecordCreate {
                key,
                fields,
                tags: Vec::new(),
            });
            let names = ["title", "description", "language", "license"];
            return Ok((names.map(String::from).to_vec(), Vec::new()));
        };
        if rec.status != Status::Live {
            out.push(inza_sync::builder::restore(&key, rec));
        }
        // Three-way merge of the metadata against the last import.
        let b: Option<model::BaseManifest> = dec_opt(rec.value(df::BASE_MANIFEST))?;
        let cur = DeckView::from_record(&key.id, rec);
        let pkg = [
            Some(m.title.clone()),
            m.description.clone(),
            m.language.clone(),
            m.license.clone(),
        ];
        let stored = [
            Some(cur.title.clone()),
            cur.description.clone(),
            cur.language.clone(),
            cur.license.clone(),
        ];
        let basev = b.map(|b| [Some(b.0), b.1, b.2, b.3]);
        let ids = [df::TITLE, df::DESCRIPTION, df::LANGUAGE, df::LICENSE];
        let names = ["title", "description", "language", "license"];
        let mut changes = Vec::new();
        let mut taken = Vec::new();
        let mut conflicts = Vec::new();
        for i in 0..4 {
            let learner_changed = basev.as_ref().is_none_or(|b| b[i] != stored[i]);
            let package_changed = basev.as_ref().is_some_and(|b| b[i] != pkg[i]);
            if !package_changed || stored[i] == pkg[i] {
                continue;
            }
            let take = if learner_changed {
                let chosen = choices
                    .deck_conflicts
                    .get(names[i])
                    .copied()
                    .or(choices.all_conflicts)
                    .unwrap_or_default();
                conflicts.push(FieldConflict {
                    field: names[i].into(),
                    base: serde_json::json!(basev.as_ref().and_then(|b| b[i].clone())),
                    learner: serde_json::json!(stored[i]),
                    package: serde_json::json!(pkg[i]),
                    chosen,
                });
                chosen == Pick::Package
            } else {
                true
            };
            if take {
                changes.push((ids[i], codec::enc_opt(pkg[i].as_ref())));
                taken.push(names[i].to_string());
            }
        }
        if cur.package_id.is_none() {
            changes.push((df::PACKAGE_ID, enc(&m.id)));
        }
        if rec.value(df::BASE_MANIFEST) != Some(base.as_slice()) {
            changes.push((df::BASE_MANIFEST, base));
        }
        out.extend(self.edit_body(&key, changes)?);
        Ok((taken, conflicts))
    }

    /// The planner shared by preview and apply.
    fn plan_import(
        &mut self,
        prepared: &PreparedImport,
        choices: &ImportChoices,
    ) -> Result<(ImportPreview, Vec<Body>)> {
        let (target, deck_rec) = self.target(prepared, choices)?;
        let deck_id = target.deck_id.clone();
        let mut bodies = Vec::new();
        let (deck_fields, deck_conflicts) =
            self.deck_bodies(prepared, &target, deck_rec.as_ref(), choices, &mut bodies)?;
        let cards = self.records(CARD)?;
        let prefix = format!("{deck_id}:");
        let mut stored: BTreeMap<String, Stored> = BTreeMap::new();
        if target.mode == TargetMode::Update {
            for (id, rec) in self.records(NOTE)? {
                if !id.0.starts_with(prefix.as_bytes()) {
                    continue;
                }
                let Some((_, nid)) = schema::parse_note_id(&id) else {
                    continue;
                };
                let note = model::note_from_fields(&nid, &rec, &rec.tags).ok();
                stored.insert(nid, Stored { rec, note });
            }
        }
        let mut pv = ImportPreview {
            package_id: prepared.manifest.id.clone(),
            title: prepared.manifest.title.clone(),
            target,
            added: Vec::new(),
            updated: Vec::new(),
            unchanged: Vec::new(),
            learner_created: Vec::new(),
            missing: Vec::new(),
            deleted: Vec::new(),
            renames: Vec::new(),
            cards: CardChanges::default(),
            assets: AssetChanges::default(),
            deck_fields,
            deck_conflicts,
            events: 0,
        };
        let pkg_ids: BTreeSet<&str> = prepared.notes.iter().map(|p| p.note.id.as_str()).collect();
        // Renames: a missing note with a base and the same content as an
        // added note.
        let missing_ids: Vec<&String> = stored
            .iter()
            .filter(|(id, s)| {
                !pkg_ids.contains(id.as_str())
                    && s.rec.status == Status::Live
                    && s.rec.value(nf::BASE).is_some()
            })
            .map(|(id, _)| id)
            .collect();
        let mut rename_of_added: BTreeMap<String, String> = BTreeMap::new();
        let mut renamed_old: BTreeSet<String> = BTreeSet::new();
        // Each missing note is hashed once: a package that renames every
        // note pairs thousands of added and missing notes.
        let mut missing_by_hash: BTreeMap<String, Vec<&String>> = BTreeMap::new();
        for old in &missing_ids {
            if let Some(n) = &stored[old.as_str()].note {
                missing_by_hash
                    .entry(deck::note_hash(n))
                    .or_default()
                    .push(old);
            }
        }
        for p in &prepared.notes {
            if stored.contains_key(&p.note.id) {
                continue;
            }
            if let Some(old) = missing_by_hash
                .get(&p.content_hash)
                .and_then(|olds| olds.iter().find(|old| !renamed_old.contains(old.as_str())))
            {
                let accepted = !choices.rejected_renames.contains(&p.note.id);
                pv.renames.push(Rename {
                    old_note: (*old).clone(),
                    new_note: p.note.id.clone(),
                    accepted,
                });
                if accepted {
                    renamed_old.insert((*old).clone());
                    rename_of_added.insert(p.note.id.clone(), (*old).clone());
                }
            }
        }

        // What the import does with each stored note that the package
        // left out: `(remembered, choice)`, or None for a note it leaves
        // as is (created by the learner, or already archived).
        let missing_choice = |nid: &String, s: &Stored| -> Result<Option<(bool, MissingChoice)>> {
            let has_base = s.rec.value(nf::BASE).is_some_and(|v| !codec::is_null(v));
            if pkg_ids.contains(nid.as_str()) || !has_base || s.rec.status != Status::Live {
                return Ok(None);
            }
            let remembered = dec_opt::<bool>(s.rec.value(nf::KEEP))?.unwrap_or(false);
            let choice = choices
                .missing
                .get(nid)
                .copied()
                .or(if remembered {
                    Some(MissingChoice::Keep)
                } else {
                    choices.all_missing
                })
                .unwrap_or_default();
            Ok(Some((remembered, choice)))
        };

        // New-card order (DECK §11 Cards): the package's cards first, in
        // package order; then the new cards of the notes outside the
        // package that stay (the learner's notes and kept notes), in their
        // order; then the learner's own variants of package notes, in
        // package order. Only cards that stay count, so the same package
        // again gives the same positions.
        let package_cards = prepared.positions.len() as u32;
        let mut unordered: Vec<(u32, RecordId)> = Vec::new();
        for (id, r) in cards
            .range(RecordId(prefix.clone().into_bytes())..)
            .take_while(|(id, _)| id.0.starts_with(prefix.as_bytes()))
        {
            let Some((_, nid, _)) = schema::parse_card_id(&schema::id_str(id)) else {
                continue;
            };
            let Some(s) = stored.get(&nid) else { continue };
            let leaves = pkg_ids.contains(nid.as_str())
                || s.rec.status == Status::Deleted
                || renamed_old.contains(&nid)
                || matches!(missing_choice(&nid, s)?, Some((_, MissingChoice::Remove)));
            if r.status == Status::Live && !leaves && !self.answered(id)? {
                unordered.push((CardRecordView::from_record(id, r).position, id.clone()));
            }
        }
        unordered.sort();
        let after_package: BTreeMap<RecordId, u32> = unordered
            .into_iter()
            .enumerate()
            .map(|(i, (_, id))| (id, package_cards + i as u32))
            .collect();
        let next = std::cell::Cell::new(package_cards + after_package.len() as u32);
        let positions_of = |nid: &str, variants: &[String]| -> BTreeMap<String, u32> {
            variants
                .iter()
                .map(|v| {
                    let p = prepared
                        .positions
                        .get(&(nid.to_string(), v.clone()))
                        .copied()
                        .unwrap_or_else(|| next.replace(next.get() + 1));
                    (v.clone(), p)
                })
                .collect()
        };

        let mut assets_after: BTreeMap<String, String> = BTreeMap::new();
        let mut assets_before: BTreeMap<String, String> = BTreeMap::new();
        for s in stored.values() {
            if s.rec.status != Status::Deleted {
                for (p, a) in model::decode_assets(s.rec.value(nf::ASSETS)) {
                    assets_before.insert(p, a.sha256);
                }
            }
        }

        for p in &prepared.notes {
            let nid = p.note.id.as_str();
            let nkey = schema::note_key(&deck_id, nid);
            let variants = p.note.variant_ids();
            match stored.get(nid) {
                None => {
                    let assets = import_assets(&p.note, prepared, &Assets::new());
                    for (path, a) in &assets {
                        assets_after.insert(path.clone(), a.sha256.clone());
                    }
                    let content = model::note_content_fields(&p.note);
                    let book = base_fields(p, &content);
                    let mut fields: Vec<_> = content.into_iter().chain(book).collect();
                    fields.push((nf::ASSETS, model::encode_assets(&assets)));
                    bodies.push(Body::RecordCreate {
                        key: nkey,
                        fields,
                        tags: tags_set(&p.note.tags).into_iter().collect(),
                    });
                    let plan = CardPlan {
                        deck: &deck_id,
                        note: nid,
                        positions: positions_of(nid, &variants),
                        variants: variants.clone(),
                        reposition: true,
                        remap: BTreeMap::new(),
                        removed: false,
                    };
                    let ch = self.plan_cards(&plan, &cards, &mut bodies)?;
                    merge_changes(&mut pv.cards, ch);
                    pv.added.push(nid.to_string());
                    if let Some(old) = rename_of_added.get(nid) {
                        self.rename_bodies(
                            &deck_id,
                            old,
                            nid,
                            &variants,
                            &cards,
                            &stored[old.as_str()].rec,
                            &mut bodies,
                            &mut pv.cards,
                        )?;
                    }
                }
                Some(s) => {
                    // A note that a deck delete removed comes back with its
                    // deck; one the learner deleted only when asked. The
                    // preview lists every note the learner deleted, also
                    // one chosen for restore (then it is updated too), so a
                    // client keeps its row and the restore can be taken
                    // back (DECK §11 Preview). A tombstone keeps the last
                    // content and base, so it merges per field like a
                    // stored note.
                    if s.rec.status == Status::Deleted && !crate::ops::deleted_with_deck(&s.rec) {
                        pv.deleted.push(nid.to_string());
                        if !choices.restore_deleted.contains(nid) {
                            continue;
                        }
                    }
                    let (upd, assets) = self.update_bodies(
                        &deck_id,
                        p,
                        s,
                        prepared,
                        choices,
                        &cards,
                        &positions_of,
                        &mut bodies,
                        &mut pv.cards,
                    )?;
                    for (path, a) in &assets {
                        assets_after.insert(path.clone(), a.sha256.clone());
                    }
                    match upd {
                        UpdateKind::Unchanged => pv.unchanged.push(nid.to_string()),
                        UpdateKind::Updated(u) => pv.updated.push(u),
                        UpdateKind::LearnerCreated(u) => pv.learner_created.push(u),
                    }
                }
            }
        }

        // Notes missing from the package.
        for (nid, s) in &stored {
            if pkg_ids.contains(nid.as_str()) || s.rec.status == Status::Deleted {
                continue;
            }
            // Archived notes reference their assets too (SYNC §10).
            for (p, a) in model::decode_assets(s.rec.value(nf::ASSETS)) {
                assets_after.insert(p, a.sha256);
            }
            if renamed_old.contains(nid) {
                continue;
            }
            let Some((remembered, choice)) = missing_choice(nid, s)? else {
                continue;
            };
            pv.missing.push(MissingNote {
                note_id: nid.clone(),
                remembered,
                choice,
            });
            let nkey = schema::note_key(&deck_id, nid);
            match choice {
                MissingChoice::Keep => {
                    if !remembered {
                        bodies.extend(self.edit_body(&nkey, vec![(nf::KEEP, enc(&true))])?);
                    }
                }
                MissingChoice::Remove => {
                    let plan = CardPlan {
                        deck: &deck_id,
                        note: nid,
                        variants: Vec::new(),
                        positions: BTreeMap::new(),
                        reposition: false,
                        remap: BTreeMap::new(),
                        removed: true,
                    };
                    let ch = self.plan_cards(&plan, &cards, &mut bodies)?;
                    merge_changes(&mut pv.cards, ch);
                    bodies.push(inza_sync::builder::archive(&nkey, &s.rec));
                }
            }
        }

        // The new cards of notes outside the package go after the
        // package's cards.
        for (id, pos) in &after_package {
            if CardRecordView::from_record(id, &cards[id]).position != *pos {
                let key = RecordKey::new(CARD, id.clone());
                bodies.extend(self.edit_body(&key, vec![(cf::POSITION, enc(pos))])?);
            }
        }

        // Assets added, replaced, and removed (sizes from the package, or
        // from the local blob).
        for (path, sha) in &assets_after {
            let size = prepared.assets.get(path).map_or(0, |a| a.size);
            match assets_before.get(path) {
                None => pv.assets.added.push(AssetChange {
                    path: path.clone(),
                    size,
                }),
                Some(old) if old != sha => pv.assets.replaced.push(AssetChange {
                    path: path.clone(),
                    size,
                }),
                _ => {}
            }
        }
        for (path, sha) in &assets_before {
            if !assets_after.contains_key(path) {
                let size = codec::unhex(sha)
                    .and_then(|h| self.media_size(&h).transpose())
                    .transpose()?
                    .unwrap_or(0);
                pv.assets.removed.push(AssetChange {
                    path: path.clone(),
                    size,
                });
            }
        }
        check_event_sizes(&bodies)?;
        pv.events = bodies.len();
        Ok((pv, bodies))
    }

    fn tag_bodies(
        &self,
        key: &RecordKey,
        have: &BTreeSet<String>,
        want: &BTreeSet<String>,
        out: &mut Vec<Body>,
    ) {
        let add: Vec<String> = want.difference(have).cloned().collect();
        let remove: Vec<String> = have.difference(want).cloned().collect();
        if !add.is_empty() || !remove.is_empty() {
            out.push(Body::TagsChange {
                key: key.clone(),
                add,
                remove,
            });
        }
    }

    /// Moves the history of a renamed note's cards to the new note (matched
    /// by variant ID) and removes the old note.
    #[allow(clippy::too_many_arguments)]
    fn rename_bodies(
        &self,
        deck_id: &str,
        old: &str,
        new: &str,
        new_variants: &[String],
        cards: &Records,
        old_rec: &Record,
        out: &mut Vec<Body>,
        ch: &mut CardChanges,
    ) -> Result<()> {
        let existing = self.cards_of_note(deck_id, old, cards);
        for (v, (id, rec)) in &existing {
            if rec.status == Status::Deleted {
                continue;
            }
            let key = RecordKey {
                rtype: CARD,
                id: id.clone(),
            };
            if new_variants.contains(v) {
                let new_id = schema::card_id(deck_id, new, v);
                out.push(Body::CardRemap {
                    old: id.clone(),
                    new: RecordId::from(new_id.as_str()),
                });
                ch.remapped.push((schema::id_str(id), new_id));
                if rec.status == Status::Live {
                    out.push(inza_sync::builder::delete(&key, rec));
                    ch.deleted.push(schema::id_str(id));
                }
            } else if rec.status == Status::Live {
                if self.answered(id)? {
                    out.push(inza_sync::builder::archive(&key, rec));
                    ch.archived.push(schema::id_str(id));
                } else {
                    out.push(inza_sync::builder::delete(&key, rec));
                    ch.deleted.push(schema::id_str(id));
                }
            }
        }
        out.push(inza_sync::builder::archive(
            &schema::note_key(deck_id, old),
            old_rec,
        ));
        Ok(())
    }

    /// An existing note: three-way merge per field (DECK §11 Learner edits).
    #[allow(clippy::too_many_arguments)]
    fn update_bodies(
        &self,
        deck_id: &str,
        p: &PreparedNote,
        s: &Stored,
        prepared: &PreparedImport,
        choices: &ImportChoices,
        cards: &Records,
        positions_of: &PositionsFn<'_>,
        out: &mut Vec<Body>,
        cch: &mut CardChanges,
    ) -> Result<(UpdateKind, Assets)> {
        let nid = p.note.id.as_str();
        let nkey = schema::note_key(deck_id, nid);
        let rec = &s.rec;
        let existing_assets = model::decode_assets(rec.value(nf::ASSETS));
        let Some(cur) = s.note.clone() else {
            return Err(Error::Decode(format!("stored note {nid} cannot be read")));
        };
        let base: Option<BTreeMap<String, String>> = dec_opt(rec.value(nf::BASE))?;
        let base_tags: BTreeSet<String> = dec_opt::<Vec<String>>(rec.value(nf::BASE_TAGS))?
            .unwrap_or_default()
            .into_iter()
            .collect();
        let base_type: Option<String> = dec_opt(rec.value(nf::BASE_TYPE))?;
        let stored_fields = model::note_content_fields(&cur);
        let base_values = base_content(rec)?;
        let pkg_fields = model::note_content_fields(&p.note);
        let stored_hashes = deck::note_field_hashes(&cur);
        let pkg_type = p.note.note_type();
        let mut u = NoteUpdate {
            note_id: nid.to_string(),
            package_fields: Vec::new(),
            tags_added: Vec::new(),
            tags_removed: Vec::new(),
            conflicts: Vec::new(),
            type_change: None,
            restored: rec.status != Status::Live,
            personal_filled: false,
            merge_invalid: false,
        };
        // The learner's version of each merge field vs the base.
        let learner_edited = match &base {
            None => true,
            Some(b) => {
                let strip = |m: &BTreeMap<String, String>| -> BTreeMap<String, String> {
                    m.iter()
                        .filter(|(k, _)| *k != "tags")
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                };
                strip(b) != strip(&stored_hashes)
                    || base_type.as_deref() != Some(cur.note_type().as_str())
            }
        };
        // Whole-note decisions: a learner-created note with this ID, or a
        // type change by the package of a note the learner edited. A type
        // change by the learner alone is a learner edit (DECK §11).
        let pkg_changed_type = match &base_type {
            Some(b) => b.as_str() != pkg_type.as_str(),
            None => pkg_type != cur.note_type(),
        };
        let whole = base.is_none() || (pkg_changed_type && learner_edited);
        let mut take_package_whole = false;
        if whole {
            let chosen = choices.conflict(nid, "*");
            u.conflicts.push(FieldConflict {
                field: "*".into(),
                base: serde_json::Value::Null,
                learner: serde_json::to_value(&cur).unwrap_or_default(),
                package: serde_json::to_value(&p.note).unwrap_or_default(),
                chosen,
            });
            take_package_whole = chosen == Pick::Package;
        }
        let mut merged: BTreeMap<FieldId, Vec<u8>>;
        let mut type_change = None;
        if whole && !take_package_whole {
            merged = stored_fields.clone();
        } else if take_package_whole || (pkg_changed_type && pkg_type != cur.note_type()) {
            // The package version of every field (a type change of an
            // unedited note, or the learner chose the package).
            merged = pkg_fields.clone();
            merged.insert(
                nf::PERSONAL,
                stored_fields
                    .get(&nf::PERSONAL)
                    .cloned()
                    .unwrap_or_else(|| NULL.to_vec()),
            );
            u.package_fields = p
                .field_hashes
                .keys()
                .filter(|k| *k != "tags")
                .cloned()
                .collect();
            if pkg_type != cur.note_type() {
                let old_v = cur.variant_ids();
                let new_v = p.note.variant_ids();
                let mapping = choices.type_maps.get(nid).cloned().unwrap_or_else(|| {
                    old_v
                        .iter()
                        .filter(|v| new_v.contains(v))
                        .map(|v| (v.clone(), v.clone()))
                        .collect()
                });
                type_change = Some(TypeChange {
                    from: cur.note_type().as_str().into(),
                    to: pkg_type.as_str().into(),
                    old_cards: old_v,
                    new_cards: new_v,
                    mapping,
                });
            }
        } else {
            merged = stored_fields.clone();
            let b = base.clone().unwrap_or_default();
            let names: BTreeSet<&String> = b
                .keys()
                .chain(stored_hashes.keys())
                .chain(p.field_hashes.keys())
                .filter(|k| *k != "tags")
                .collect();
            for name in names {
                let (bh, sh, ph) = (
                    b.get(name),
                    stored_hashes.get(name),
                    p.field_hashes.get(name),
                );
                // A field of another note type (after a type change by the
                // learner) has no place in the learner's note.
                let fits = fid(name).is_some_and(|f| {
                    stored_fields.contains_key(&f)
                        || (f >= nf::MASK_START && cur.note_type() == deck::NoteType::Occlusion)
                });
                let learner = sh != bh;
                let package = ph != bh && fits;
                let take = match (learner, package) {
                    (_, false) => false,
                    (false, true) => true,
                    (true, true) if sh == ph => false,
                    (true, true) => {
                        let chosen = choices.conflict(nid, name);
                        u.conflicts.push(FieldConflict {
                            field: name.clone(),
                            base: json_of(&base_values, name),
                            learner: json_of(&stored_fields, name),
                            package: json_of(&pkg_fields, name),
                            chosen,
                        });
                        chosen == Pick::Package
                    }
                };
                if take && let Some(f) = fid(name) {
                    let v = match pkg_fields.get(&f) {
                        Some(v) => v.clone(),
                        None => model::cleared(
                            stored_fields.get(&f).map_or(&NULL[..], |v| v.as_slice()),
                            f,
                        ),
                    };
                    merged.insert(f, v);
                    u.package_fields.push(name.clone());
                }
            }
            if cur.note_type() == deck::NoteType::Occlusion {
                let present = mask_ids(&merged);
                merged.insert(
                    nf::MASK_ORDER,
                    enc(&merged_mask_order(&p.note, &cur, &present)),
                );
            }
        }
        // `personal` belongs to the learner: filled only when empty.
        if cur.personal.is_none() && p.note.personal.is_some() {
            merged.insert(nf::PERSONAL, enc(&p.note.personal));
            u.personal_filled = true;
        }
        // Tags: per-tag merge, never a conflict.
        let pkg_tags = tags_set(&p.note.tags);
        let want_tags: BTreeSet<String> = if whole && !take_package_whole && base.is_none() {
            rec.tags.clone()
        } else if base.is_none() {
            pkg_tags.clone()
        } else {
            let added: BTreeSet<&String> = pkg_tags.difference(&base_tags).collect();
            let removed: BTreeSet<&String> = base_tags.difference(&pkg_tags).collect();
            rec.tags
                .iter()
                .chain(added.iter().copied())
                .filter(|t| !removed.contains(t))
                .cloned()
                .collect()
        };
        u.tags_added = want_tags.difference(&rec.tags).cloned().collect();
        u.tags_removed = rec.tags.difference(&want_tags).cloned().collect();
        let mut merged_note = model::note_from_fields(nid, &merged, &want_tags)?;
        if !deck::validate_note(&merged_note, None).is_empty() {
            // A merge of valid fields can break a cross-field rule (a cloze
            // `typed` with no cloze, ...): keep the learner version.
            u.merge_invalid = true;
            u.package_fields.clear();
            merged = stored_fields.clone();
            merged_note = cur.clone();
            type_change = None;
        }
        let assets = import_assets(&merged_note, prepared, &existing_assets);
        let mut changes = model::content_changes(rec, &merged);
        let content_changed = !changes.is_empty();
        let mut book = base_fields(p, &pkg_fields);
        book.retain(|(f, v)| rec.value(*f) != Some(v.as_slice()));
        changes.extend(book);
        if rec.status == Status::Deleted {
            for f in [nf::KEEP, nf::DELETED_WITH_DECK] {
                if rec.value(f).is_some_and(|v| !codec::is_null(v)) {
                    changes.push((f, NULL.to_vec()));
                }
            }
        }
        if assets != existing_assets {
            changes.push((nf::ASSETS, model::encode_assets(&assets)));
        }
        if rec.status != Status::Live {
            out.push(inza_sync::builder::restore(&nkey, rec));
        }
        out.extend(self.edit_body(&nkey, changes)?);
        self.tag_bodies(&nkey, &rec.tags, &want_tags, out);
        let variants = merged_note.variant_ids();
        let remap = type_change
            .as_ref()
            .map(|t| t.mapping.clone())
            .unwrap_or_default();
        let plan = CardPlan {
            deck: deck_id,
            note: nid,
            positions: positions_of(nid, &variants),
            variants,
            reposition: true,
            remap,
            removed: false,
        };
        let ch = self.plan_cards(&plan, cards, out)?;
        merge_changes(cch, ch);
        u.type_change = type_change;
        let changed = content_changed
            || !u.tags_added.is_empty()
            || !u.tags_removed.is_empty()
            || u.restored
            || !u.conflicts.is_empty();
        let kind = if base.is_none() {
            UpdateKind::LearnerCreated(u)
        } else if changed {
            UpdateKind::Updated(u)
        } else {
            UpdateKind::Unchanged
        };
        Ok((kind, assets))
    }
}

/// New-card positions of a note's variants: `(note, variants)`.
type PositionsFn<'a> = dyn Fn(&str, &[String]) -> BTreeMap<String, u32> + 'a;

enum UpdateKind {
    Unchanged,
    Updated(NoteUpdate),
    LearnerCreated(NoteUpdate),
}

/// Refuses an import with a note too large for one event (SYNC §8.6),
/// before anything is written: the preview names each such note.
fn check_event_sizes(bodies: &[Body]) -> Result<()> {
    use inza_sync::event::{Event, MAX_EVENT_BYTES};
    use inza_sync::types::{DeviceId, EventId};
    let mut big = Vec::new();
    for b in bodies {
        let (key, raw) = match b {
            Body::RecordCreate { key, fields, .. } => {
                (key, fields.iter().map(|(_, v)| v.len()).sum::<usize>())
            }
            Body::RecordEdit { key, fields, .. } => {
                (key, fields.iter().map(|f| f.value.len()).sum::<usize>())
            }
            _ => continue,
        };
        // Only a body near the limit is encoded here (encoding all of them
        // twice would slow every import).
        if raw + 64 * 1024 < MAX_EVENT_BYTES {
            continue;
        }
        let ev = Event {
            id: EventId::new(DeviceId([0xff; 16]), u64::MAX),
            kind_version: b.kind().current_version(),
            device_time: i64::MAX,
            group_id: Some([0xff; 16]),
            group_end: true,
            body: b.clone(),
        };
        let n = ev.encode().len();
        if n > MAX_EVENT_BYTES {
            let what = match key.rtype {
                NOTE => format!(
                    "note `{}`",
                    schema::parse_note_id(&key.id).map_or_else(|| schema::id_str(&key.id), |x| x.1)
                ),
                _ => schema::id_str(&key.id),
            };
            big.push(format!("{what} ({} KiB)", n.div_ceil(1024)));
        }
    }
    if big.is_empty() {
        return Ok(());
    }
    Err(invalid(format!(
        "a note can be at most 512 KiB, with its import bookkeeping; too large: {}. \
         Split the note, or move large content into media files",
        big.join(", ")
    )))
}

fn merge_changes(into: &mut CardChanges, ch: CardChanges) {
    into.new.extend(ch.new);
    into.kept.extend(ch.kept);
    into.restored.extend(ch.restored);
    into.archived.extend(ch.archived);
    into.deleted.extend(ch.deleted);
    into.remapped.extend(ch.remapped);
}
