//! `inza login`, `logout`, `status`, `sync`, and `conflicts`.

use std::collections::BTreeMap;

use inza_core::{ConflictEntry, FieldChoice, MediaDownload};
use serde::Serialize;
use serde_json::{Value, json};

use crate::Ctx;
use crate::cli::{ConflictsCmd, KeepArg, MediaArg};
use crate::error::{Error, Result};
use crate::net::{self, Login};
use crate::output::Ansi;
use crate::text::{count, event_kind, truncate};

pub fn login(
    cx: &mut Ctx,
    client_id: Option<String>,
    account: Option<String>,
    token: Option<String>,
) -> Result {
    let how = match token {
        Some(t) => Login::Token(t),
        None => Login::Discover { client_id, account },
    };
    let signed = net::login(cx.profile()?, how)?;
    cx.out.emit(&signed, |_| {
        format!(
            "Signed in to {} as {}. Run `inza sync` to sync this device.",
            signed.server, signed.account
        )
    });
    Ok(())
}

pub fn logout(cx: &mut Ctx) -> Result {
    let p = cx.profile()?;
    p.cfg.token = None;
    p.cfg.account = None;
    p.save()?;
    cx.out.emit(&json!({ "signed_out": true }), |_| {
        "Signed out. The local store stays; `inza login` signs in again.".into()
    });
    Ok(())
}

pub fn status(cx: &mut Ctx) -> Result {
    let mut s = cx.store()?;
    let st = s.device().state().map_err(inza_core::Error::from)?;
    let unsent = s.device().unacked().map_err(inza_core::Error::from)?;
    let media = s.media_status()?;
    let p = cx.profile()?;
    let v = json!({
        "data_dir": p.dir,
        "server": p.server(),
        "account": p.cfg.account,
        "signed_in": p.cfg.token.is_some(),
        "device_id": st.device_id.to_string(),
        "cursor": st.cursor,
        "unsent_changes": unsent,
        "media": media,
    });
    let dir = p.dir.display().to_string();
    let server = p
        .server()
        .unwrap_or("(none: run `inza login --server URL`)")
        .to_string();
    let account = p
        .cfg
        .account
        .clone()
        .unwrap_or_else(|| "(not signed in: run `inza login`)".into());
    cx.out.emit(&v, |a| {
        let row = |k: &str, v: String| format!("{}  {v}", a.bold(&format!("{k:<8}")));
        [
            row("Data", dir),
            row("Server", server),
            row("Account", account),
            row("Device", st.device_id.to_string()),
            row("Unsent", count(unsent, "change")),
            row(
                "Media",
                format!(
                    "{} here · {} to upload · {} to download",
                    media.local, media.pending_upload, media.missing
                ),
            ),
        ]
        .join("\n")
    });
    Ok(())
}

pub fn sync(cx: &mut Ctx, media: MediaArg) -> Result {
    let download = match media {
        MediaArg::All => MediaDownload::All,
        MediaArg::DueSoon => MediaDownload::DueSoon,
        MediaArg::None => MediaDownload::None,
    };
    let mut s = cx.store()?;
    let r = net::sync(cx.profile()?, &mut s, download)?;
    cx.out.emit(&r, |a| {
        let m = &r.media;
        let mut t = vec![format!(
            "Synced with {}. Media: {} uploaded, {} downloaded.",
            r.server, m.uploaded, m.downloaded
        )];
        if r.needs_update {
            t.push(
                a.yellow("The server has changes this version of inza cannot read: update inza."),
            );
        }
        if r.waiting_for_server {
            t.push(a.yellow(&format!(
                "The server does not support {} yet; they stay queued.",
                count(r.unsent_changes, "local change")
            )));
        } else if !r.up_to_date {
            t.push(a.yellow("Not up to date yet: run `inza sync` again."));
        }
        let failed = m.upload_failed.len() + m.download_failed.len();
        if failed > 0 {
            t.push(a.yellow(&format!(
                "{} failed: run `inza sync` again.",
                count(failed, "media transfer")
            )));
        }
        if !m.too_large.is_empty() {
            t.push(a.yellow(&format!(
                "{} larger than 100 MiB stay on this device.",
                count(m.too_large.len(), "media file")
            )));
        }
        if !m.unavailable.is_empty() {
            t.push(format!(
                "{} not on the server yet (another device has not uploaded them).",
                count(m.unavailable.len(), "media file")
            ));
        }
        if r.open_conflicts > 0 || r.rejected > 0 {
            t.push(format!(
                "{} and {}: run `inza conflicts`.",
                count(r.open_conflicts, "open conflict"),
                count(r.rejected, "rejected change")
            ));
        }
        t.join("\n")
    });
    Ok(())
}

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

pub fn conflicts(cx: &mut Ctx, c: Option<ConflictsCmd>) -> Result {
    let mut s = cx.store()?;
    match c.unwrap_or(ConflictsCmd::List { all: false }) {
        ConflictsCmd::List { all } => {
            let issues = Issues {
                conflicts: s.conflicts(!all)?,
                rejected: s
                    .device()
                    .rejections()
                    .map_err(inza_core::Error::from)?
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
        }
        ConflictsCmd::Resolve {
            id,
            keep,
            field,
            value,
            restore,
        } => {
            let all = s.conflicts(false)?;
            let matches: Vec<&ConflictEntry> =
                all.iter().filter(|c| c.id.starts_with(&id)).collect();
            let c = match matches.as_slice() {
                [c] => *c,
                [] => {
                    return Err(Error::usage(format!(
                        "no conflict {id}: run `inza conflicts list --all`"
                    )));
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
                .filter(|f| {
                    field
                        .as_ref()
                        .is_none_or(|x| *x == f.name || *x == f.field_id.to_string())
                })
                .collect();
            if let Some(f) = &field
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
                let choice = match (&value, keep) {
                    (Some(v), _) => FieldChoice::Value {
                        value: serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.clone())),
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
        }
    }
    Ok(())
}

fn short(v: &Value) -> String {
    let s = match v {
        Value::String(s) => format!("\"{s}\""),
        Value::Null => "(none)".into(),
        other => other.to_string(),
    };
    truncate(&s.replace('\n', " "), 50)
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
            a.bold(&c.id[..c.id.len().min(12)]),
            c.record_type,
            c.record_id,
            c.kind
        ));
        for f in &c.fields {
            t.push(format!(
                "    {}: current {} | proposed {}",
                f.name,
                short(&f.current),
                short(&f.proposed)
            ));
        }
    }
    if !i.conflicts.is_empty() {
        t.push(a.dim("Resolve with `inza conflicts resolve ID --keep current|proposed`."));
    }
    for r in &i.rejected {
        t.push(format!("{} {}: {}", a.yellow("rejected"), r.kind, r.reason));
    }
    t.join("\n")
}
