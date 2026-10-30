//! `inza conflicts`: the sync issues list (SYNC_DESIGN §6.2, §9.5), open
//! conflicts and rejected changes, and how a conflict is resolved.

use std::collections::BTreeMap;

use inza_core::sync::event::Kind;
use inza_core::{ConflictEntry, FieldChoice};
use serde::Serialize;
use serde_json::{Value, json};

use crate::Ctx;
use crate::cli::{ConflictsCmd, KeepArg};
use crate::error::{Error, Result};
use crate::note_input::set_fields;
use crate::output::Ansi;
use crate::text::{count, one_line, short_value, truncate};

/// Conflict fields that are top-level keys of a note in the deck format;
/// `--value` takes them as `inza note edit --set` does. Other fields
/// (`masks/<id>`, newer fields) take JSON.
const NOTE_KEYS: &[&str] = &[
    "language", "media", "personal", "prompt", "answer", "hint", "typed", "reverse", "text",
    "extra", "image", "hide",
];

#[derive(Serialize)]
struct Rejected {
    /// The rejected event: `<device id>/<device seq>`.
    event: String,
    seq: u64,
    kind: &'static str,
    reason: String,
}

#[derive(Serialize)]
struct Issues {
    conflicts: Vec<ConflictEntry>,
    rejected: Vec<Rejected>,
}

pub fn run(cx: &mut Ctx, c: Option<ConflictsCmd>) -> Result {
    match c.unwrap_or(ConflictsCmd::List { all: false }) {
        ConflictsCmd::List { all } => list(cx, all),
        ConflictsCmd::Resolve {
            id,
            keep,
            field,
            value,
            restore,
        } => resolve(cx, &id, keep, field.as_deref(), value.as_deref(), restore),
    }
}

fn list(cx: &mut Ctx, all: bool) -> Result {
    let s = cx.store()?;
    let issues = Issues {
        conflicts: s.conflicts(!all)?,
        rejected: s
            .device()
            .rejections()?
            .into_iter()
            .map(|r| Rejected {
                event: format!("{}/{}", r.event.device, r.event.seq),
                seq: r.seq,
                kind: event_kind(r.kind),
                reason: r.reason,
            })
            .collect(),
    };
    cx.out.emit(&issues, |a| issues_text(&issues, a));
    Ok(())
}

fn resolve(
    cx: &mut Ctx,
    id: &str,
    keep: KeepArg,
    field: Option<&str>,
    value: Option<&str>,
    restore: bool,
) -> Result {
    let mut s = cx.store()?;
    let all = s.conflicts(false)?;
    let matches: Vec<&ConflictEntry> = all.iter().filter(|c| c.id.starts_with(id)).collect();
    let c = match matches.as_slice() {
        [c] => *c,
        [] => {
            return Err(Error::new(
                "not_found",
                format!("not found: conflict {id} (`inza conflicts list --all` lists them)"),
            ));
        }
        _ => {
            return Err(Error::usage(format!(
                "{id} matches {}: give more characters",
                count(matches.len(), "conflict")
            )));
        }
    };
    if !c.open {
        return Err(Error::usage(format!(
            "conflict {} is resolved already",
            c.id
        )));
    }
    let chosen: Vec<_> = c
        .fields
        .iter()
        .filter(|f| field.is_none_or(|x| x == f.name || x == f.field_id.to_string()))
        .collect();
    if let Some(f) = field
        && chosen.is_empty()
    {
        let names: Vec<&str> = c.fields.iter().map(|f| f.name.as_str()).collect();
        return Err(Error::usage(format!(
            "conflict {} has no field `{f}`; its fields: {}",
            c.id,
            names.join(", ")
        )));
    }
    if value.is_some() && chosen.len() > 1 {
        return Err(Error::usage(
            "--value needs --field: the conflict has several fields",
        ));
    }
    let mut choices = BTreeMap::new();
    for f in chosen {
        let choice = match (value, keep) {
            // A note field takes the deck format, as in
            // `inza note edit --set`: `answer=text` is content.
            (Some(v), _)
                if c.record_type == "note"
                    && c.kind != "whole_record"
                    && NOTE_KEYS.contains(&f.name.as_str()) =>
            {
                let note = s.note(&c.record_id)?.note;
                let edited = set_fields(&note, &[format!("{}={v}", f.name)])?;
                let mut j = serde_json::to_value(&edited).expect("a note serializes");
                FieldChoice::Value {
                    value: j.get_mut(&f.name).map(Value::take).unwrap_or(Value::Null),
                }
            }
            (Some(v), _) => FieldChoice::Value {
                value: serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_string())),
            },
            (None, KeepArg::Current) => FieldChoice::Current,
            (None, KeepArg::Proposed) => FieldChoice::Proposed,
        };
        choices.insert(f.field_id, choice);
    }
    s.resolve_conflict(&c.id, &choices, restore)?;
    cx.out.emit(&json!({ "resolved": c.id }), |_| {
        format!("Resolved {}. Run `inza sync` to send it.", c.id)
    });
    Ok(())
}

/// The SYNC_DESIGN §5.2 name of an event kind.
fn event_kind(kind: u16) -> &'static str {
    match Kind::from_u16(kind) {
        Some(Kind::Review) => "review",
        Some(Kind::ReviewUndo) => "review_undo",
        Some(Kind::ScheduleSet) => "schedule_set",
        Some(Kind::CardRemap) => "card_remap",
        Some(Kind::ReviewHistoryDelete) => "review_history_delete",
        Some(Kind::RecordCreate) => "record_create",
        Some(Kind::RecordEdit) => "record_edit",
        Some(Kind::RecordDelete) => "record_delete",
        Some(Kind::RecordArchive) => "record_archive",
        Some(Kind::RecordRestore) => "record_restore",
        Some(Kind::TagsChange) => "tags_change",
        Some(Kind::ConflictResolve) => "conflict_resolve",
        Some(Kind::FsrsParamsSet) => "fsrs_params_set",
        None => "unknown",
    }
}

fn issues_text(i: &Issues, a: Ansi) -> String {
    if i.conflicts.is_empty() && i.rejected.is_empty() {
        return "No open conflicts and no rejected changes.".into();
    }
    let mut t = Vec::new();
    for c in &i.conflicts {
        let state = if c.open { "" } else { ", resolved" };
        t.push(format!(
            "{} {} {} ({}{state})",
            // The whole ID: conflicts from one sync share a long prefix.
            a.bold(&c.id),
            c.record_type,
            truncate(&c.record_id, 80),
            c.kind
        ));
        for f in &c.fields {
            t.push(format!(
                "    {}: current {} | proposed {}",
                f.name,
                short_value(&f.current, 50),
                short_value(&f.proposed, 50)
            ));
        }
    }
    if !i.conflicts.is_empty() {
        t.push(a.dim("Resolve with `inza conflicts resolve ID --keep current|proposed`."));
    }
    if i.conflicts
        .iter()
        .any(|c| c.open && c.kind == "edit_on_deleted")
    {
        t.push(a.dim("For a record deleted on one device and edited on another, --restore brings it back with the edit."));
    }
    for r in &i.rejected {
        t.push(format!(
            "{} {}: {}",
            a.yellow("rejected"),
            r.kind,
            one_line(&r.reason)
        ));
    }
    t.join("\n")
}
