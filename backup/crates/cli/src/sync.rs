//! `inza sync` and `inza status`: the local replica and the server.
//!
//! Sync runs `inza_core::http::HttpTransport` over blocking reqwest, events
//! first (SYNC_DESIGN §8), then media (§10). For each, network failures,
//! timeouts, 429, and 5xx are retried with the §9.7 backoff until five fail
//! in a row; a refused token is refreshed once. One sync runs at a time per
//! profile (§8.5).

use std::time::Duration;

use inza_core::http::HttpTransport;
use inza_core::sync::Error as SyncError;
use inza_core::sync::wire::Backoff;
use inza_core::{MediaDownload, MediaSyncOptions, MediaSyncReport, Store};
use serde::Serialize;
use serde_json::json;

use crate::Ctx;
use crate::auth::{access_token, refresh};
use crate::cli::MediaArg;
use crate::error::{Error, Result};
use crate::net::{Http, client};
use crate::output::{Ansi, stderr_line};
use crate::profile::{Profile, normalize_server};
use crate::text::{count, one_line};

/// Sync attempts after a transient failure, so a command never hangs for
/// the full §9.7 cap.
const SYNC_RETRIES: u32 = 5;
/// A longer `Retry-After` ends the command instead of waiting.
const MAX_RETRY_AFTER_MS: u64 = 60_000;

/// What `inza sync` did.
#[derive(Serialize)]
struct SyncSummary {
    server: String,
    /// The local store is up to date with the server.
    up_to_date: bool,
    rounds: usize,
    snapshots: usize,
    repairs: usize,
    /// The server does not support some local changes yet (an older server
    /// version); they stay queued.
    waiting_for_server: bool,
    /// The server has changes this version of inza cannot read.
    needs_update: bool,
    media: MediaSyncReport,
    unsent_changes: usize,
    open_conflicts: usize,
    rejected: usize,
}

pub fn run(cx: &mut Ctx, media: MediaArg) -> Result {
    let download = match media {
        MediaArg::All => MediaDownload::All,
        MediaArg::DueSoon => MediaDownload::DueSoon,
        MediaArg::None => MediaDownload::None,
    };
    let mut s = cx.store()?;
    let r = sync(cx.profile()?, &mut s, download)?;
    cx.out.emit(&r, |a| summary_text(&r, a));
    Ok(())
}

/// Syncs events, then media.
fn sync(p: &mut Profile, s: &mut Store, download: MediaDownload) -> Result<SyncSummary> {
    // One sync in flight per device (SYNC_DESIGN §8.5): a second `inza
    // sync` on this profile waits for the first, and for an `inza login`.
    // Then the server and sign-in are read again, before any check, since
    // they may have changed meanwhile (a refresh token works once).
    let _lock = p.lock_sync()?;
    p.reload()?;
    let server = p.require_server()?;
    // The saved token and the local replica belong to the saved server;
    // never send them to another one.
    if let Some(saved) = &p.cfg.server
        && normalize_server(saved).ok().as_ref() != Some(&server)
    {
        return Err(Error::usage(format!(
            "this profile is signed in to {saved}, not {server}: use another --profile, or `inza login --server {server}`"
        )));
    }
    let mut t = HttpTransport::new(Http {
        base: server.clone(),
        token: access_token(p)?,
        client: client(),
        oversized: false,
    });
    let rep = retrying(p, s, &mut t, &server, |s, t| s.sync(t))?;
    // The media routes take the account's rate too (§9.7): the same
    // retries. A new run starts the media sync again where the store is.
    let opts = MediaSyncOptions { download };
    let media = retrying(p, s, &mut t, &server, |s, t| t.sync_media(s, &opts))?;
    Ok(SyncSummary {
        server,
        up_to_date: rep.done,
        rounds: rep.rounds,
        snapshots: rep.snapshots,
        repairs: rep.repairs,
        waiting_for_server: rep.backoff,
        needs_update: rep.blocked,
        media,
        unsent_changes: s.device().unacked()?,
        open_conflicts: s.conflicts(true)?.len(),
        rejected: s.device().rejections()?.len(),
    })
}

/// The event sync or the media sync (`run`), with retries. The retries
/// count failures in a row: a round that went further than any before in
/// this run (the outbox at its smallest, or the cursor at its highest)
/// starts the count again, so a long sync on a bad network ends only when
/// it stops moving. Best values, not the last ones: a server reset moves
/// the cursor back, and then forward again is not progress.
fn retrying<T>(
    p: &mut Profile,
    s: &mut Store,
    t: &mut HttpTransport<Http>,
    server: &str,
    mut run: impl FnMut(&mut Store, &mut HttpTransport<Http>) -> inza_core::Result<T>,
) -> Result<T> {
    let progress = |s: &Store| -> Result<(usize, u64)> {
        let d = s.device();
        Ok((d.unacked()?, d.state()?.cursor))
    };
    let mut best = progress(s)?;
    let mut backoff = Backoff::new();
    let mut refreshed = false;
    loop {
        let err = match run(s, t) {
            Ok(r) => return Ok(r),
            Err(inza_core::Error::Sync(e)) => e,
            Err(e) => return Err(e.into()),
        };
        let now = progress(s)?;
        if now.0 < best.0 || now.1 > best.1 {
            backoff.reset();
        }
        best = (best.0.min(now.0), best.1.max(now.1));
        let may_retry = backoff.attempts() < SYNC_RETRIES;
        match err {
            SyncError::Http { status: 401, .. } if !refreshed => {
                refreshed = true;
                t.client.token = refresh(p)?;
            }
            SyncError::Http { status: 401, .. } => {
                return Err(Error::auth(
                    "the server refused the sign-in: run `inza login`",
                ));
            }
            SyncError::Http { status: 426, .. } => {
                return Err(Error::new(
                    "update_required",
                    "the server needs a newer version of inza; your changes stay queued until you update",
                ));
            }
            SyncError::Http {
                status: 429 | 500..=599,
                retry_after_ms: Some(ms),
                ..
            } if ms > MAX_RETRY_AFTER_MS => {
                return Err(Error::network(format!(
                    "{}; it asks to wait {} s: run `inza sync` later",
                    describe(&err, server),
                    ms / 1000
                )));
            }
            SyncError::Network(m) if t.client.oversized => {
                return Err(Error::network(format!(
                    "{server}: {m}; it is broken or not an Inza server"
                )));
            }
            SyncError::Network(_)
            | SyncError::Http {
                status: 429 | 500..=599,
                ..
            } if may_retry => {
                let retry_after = match err {
                    SyncError::Http { retry_after_ms, .. } => retry_after_ms,
                    _ => None,
                };
                let ms = backoff.next_delay(crate::random_u64(), retry_after);
                stderr_line(format_args!(
                    "{}; retrying in {:.1} s",
                    describe(&err, server),
                    ms as f64 / 1000.0
                ));
                std::thread::sleep(Duration::from_millis(ms));
            }
            // Another command wrote to the store while the sync read it
            // (SQLite does not wait then): the sync is safe to run again.
            SyncError::Sqlite(e)
                if may_retry
                    && matches!(
                        e.sqlite_error_code(),
                        Some(
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        )
                    ) =>
            {
                let ms = backoff.next_delay(crate::random_u64(), None);
                std::thread::sleep(Duration::from_millis(ms));
            }
            SyncError::Sqlite(e) => return Err(crate::error::storage(&e)),
            e => return Err(Error::network(describe(&e, server))),
        }
    }
}

fn describe(e: &SyncError, server: &str) -> String {
    match e {
        SyncError::Network(m) => format!("cannot reach {server}: {m}"),
        SyncError::Http { status: 429, .. } => format!("{server} asks to slow down (HTTP 429)"),
        SyncError::Http { status, .. } => format!("{server} answered HTTP {status}"),
        other => format!("sync with {server}: {other}"),
    }
}

fn summary_text(r: &SyncSummary, a: Ansi) -> String {
    let m = &r.media;
    let mut t = vec![format!(
        "Synced with {}. Media: {} uploaded, {} downloaded.",
        r.server, m.uploaded, m.downloaded
    )];
    if r.needs_update {
        t.push(a.yellow("The server has changes this version of inza cannot read: update inza."));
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
}

pub fn status(cx: &mut Ctx) -> Result {
    let mut s = cx.store()?;
    let device = s.device().state()?;
    let unsent = s.device().unacked()?;
    let media = s.media_status()?;
    let p = cx.profile()?;
    let v = json!({
        "data_dir": p.dir,
        "server": p.server(),
        "account": p.cfg.account,
        "signed_in": p.cfg.token.is_some(),
        "device_id": device.device_id.to_string(),
        "cursor": device.cursor,
        "unsent_changes": unsent,
        "media": media,
    });
    let dir = p.dir.display().to_string();
    let server = p
        .server()
        .unwrap_or("(none: run `inza login --server URL`)")
        .to_string();
    // The account name comes from the server.
    let account = match (p.cfg.account.as_deref().map(one_line), &p.cfg.token) {
        (Some(a), Some(_)) => a,
        (Some(a), None) => format!("{a} (signed out: run `inza login`)"),
        (None, _) => "(not signed in: run `inza login`)".into(),
    };
    cx.out.emit(&v, |a| {
        let row = |k: &str, v: String| format!("{}  {v}", a.bold(&format!("{k:<8}")));
        [
            row("Data", dir),
            row("Server", server),
            row("Account", account),
            row("Device", device.device_id.to_string()),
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
