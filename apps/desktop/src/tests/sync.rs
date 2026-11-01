//! The sync worker against a fake server on a local port: offline, server
//! errors, `Retry-After`, an expired sign-in, and device sign-in with
//! cancel. Then what the app shows for these events.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::{AppContext as _, TestAppContext};

use super::TempDir;
use crate::account::Account;
use crate::net::{CANCELLED, Prompt};
use crate::state::AppState;
use crate::sync::{self, Event, SyncError, SyncErrorKind, SyncHandle};

/// A listener on a free port of the range this app's tests use.
fn listen() -> TcpListener {
    (18600..18700)
        .find_map(|port| TcpListener::bind(("127.0.0.1", port)).ok())
        .expect("a free port in 18600-18699")
}

/// An answer: status, extra headers, body.
type Reply = (u16, Vec<(&'static str, String)>, String);

/// A tiny HTTP/1.1 server: one request per connection, answered by
/// `handler(method, path)`. It runs until the test process ends.
fn serve(handler: impl Fn(&str, &str) -> Reply + Send + 'static) -> String {
    serve_auth(move |method, path, _| handler(method, path))
}

/// [`serve`] with the request's `Authorization` header.
fn serve_auth(handler: impl Fn(&str, &str, &str) -> Reply + Send + 'static) -> String {
    let listener = listen();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Some((method, path, auth)) = read_request(&stream) {
                let (status, headers, body) = handler(&method, &path, &auth);
                let mut head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                let mut stream = stream;
                let _ = write!(stream, "{head}\r\n{body}");
            }
        }
    });
    url
}

fn read_request(stream: &TcpStream) -> Option<(String, String, String)> {
    let mut r = BufReader::new(stream);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut it = line.split_whitespace();
    let (method, path) = (it.next()?.to_string(), it.next()?.to_string());
    let (mut len, mut auth) = (0, String::new());
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        if h.trim().is_empty() {
            break;
        }
        let lower = h.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        if lower.starts_with("authorization:") {
            auth = h["authorization:".len()..].trim().to_string();
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    Some((method, path, auth))
}

fn json(v: serde_json::Value) -> Reply {
    (
        200,
        vec![("content-type", "application/json".into())],
        v.to_string(),
    )
}

/// The worker on a new account with this server and, when `token`, a
/// sign-in.
fn worker(server: &str, token: bool) -> (SyncHandle, UnboundedReceiver<Event>, TempDir) {
    let dir = TempDir::new();
    let mut acct = Account::open(dir.0.clone()).unwrap();
    acct.cfg.server = Some(server.to_string());
    acct.cfg.client_id = Some("inza-desktop-test".into());
    if token {
        acct.cfg.access_token = Some("token".into());
    }
    let (handle, events) = sync::start(Arc::new(Mutex::new(acct)));
    (handle, events, dir)
}

/// The next event within `secs` seconds.
fn next(events: &mut UnboundedReceiver<Event>, secs: f64) -> Option<Event> {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        if let Ok(ev) = events.try_recv() {
            return Some(ev);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

/// The end of the next sync, and when it came.
fn finished(events: &mut UnboundedReceiver<Event>, secs: f64) -> (SyncError, Instant) {
    assert!(matches!(next(events, secs), Some(Event::Started)));
    match next(events, 30.0) {
        Some(Event::Finished(Err(e))) => (e, Instant::now()),
        other => panic!("a failed sync, not {other:?}"),
    }
}

/// A server that cannot be reached is Offline; the worker tries again
/// within the first backoff step (under 1 s), then backs off.
#[test]
fn offline_tries_again_with_backoff() {
    // A port nothing listens on: from the top of the range, which the
    // other tests' servers (from the bottom) do not reach.
    let port = (18600..18700)
        .rev()
        .find(|p| TcpListener::bind(("127.0.0.1", *p)).is_ok())
        .unwrap();
    let url = format!("http://127.0.0.1:{port}");
    let (_h, mut events, _dir) = worker(&url, true);
    let (e, at) = finished(&mut events, 5.0);
    assert_eq!(e.kind, SyncErrorKind::Offline);
    let (e, again) = finished(&mut events, 1.5);
    assert_eq!(e.kind, SyncErrorKind::Offline);
    assert!(again - at < Duration::from_millis(1500));
}

/// A server error tries again soon; a refused sign-in (401) waits for the
/// learner instead of retrying.
#[test]
fn server_errors_retry_and_a_refused_sign_in_waits() {
    let url = serve(|_, _| (503, vec![], String::new()));
    let (_h, mut events, _dir) = worker(&url, true);
    let (e, _) = finished(&mut events, 5.0);
    assert_eq!(e.kind, SyncErrorKind::Failed);
    let (e, _) = finished(&mut events, 1.5);
    assert_eq!(e.kind, SyncErrorKind::Failed);

    let url = serve(|_, _| (401, vec![], String::new()));
    let (h, mut events, _dir) = worker(&url, true);
    let (e, _) = finished(&mut events, 5.0);
    assert_eq!(e.kind, SyncErrorKind::NeedsAction);
    // A retry of a first failure would come within 1 s.
    assert!(next(&mut events, 1.5).is_none(), "no retry");
    // Sync now still tries.
    h.now();
    let (e, _) = finished(&mut events, 5.0);
    assert_eq!(e.kind, SyncErrorKind::NeedsAction);
}

/// 429 with `Retry-After: 2`: the next try waits two seconds (SYNC §9.7),
/// longer than the first backoff step.
#[test]
fn a_busy_server_is_tried_again_after_its_retry_after() {
    let url = serve(|_, _| (429, vec![("retry-after", "2".into())], String::new()));
    let (_h, mut events, _dir) = worker(&url, true);
    let (e, at) = finished(&mut events, 5.0);
    assert_eq!(e.retry_after, Some(Duration::from_secs(2)));
    let (_, again) = finished(&mut events, 4.0);
    let waited = again - at;
    assert!(
        waited >= Duration::from_millis(1900),
        "tried again after {waited:?}"
    );
}

/// The device sign-in flow (RFC 8628) of an issuer that is not the dev
/// issuer: the token endpoint says "pending" until `approved`.
fn issuer(approved: Arc<AtomicBool>) -> String {
    let base = Arc::new(Mutex::new(String::new()));
    let b = base.clone();
    let url = serve(move |_, path| {
        let base = b.lock().unwrap().clone();
        match path {
            "/.well-known/oauth-protected-resource" => {
                json(serde_json::json!({"authorization_servers": [format!("{base}/issuer")]}))
            }
            "/issuer/.well-known/oauth-authorization-server" => json(serde_json::json!({
                "token_endpoint": format!("{base}/issuer/token"),
                "device_authorization_endpoint": format!("{base}/issuer/device"),
            })),
            "/issuer/device" => json(serde_json::json!({
                "device_code": "dc", "user_code": "WXYZ",
                "verification_uri": format!("{base}/verify"),
                "interval": 1, "expires_in": 600,
            })),
            "/issuer/token" if approved.load(Ordering::SeqCst) => {
                json(serde_json::json!({"access_token": "t", "expires_in": 3600}))
            }
            "/issuer/token" => json(serde_json::json!({"error": "authorization_pending"})),
            "/v1/api/me" => json(serde_json::json!({"account": "acct-1"})),
            _ => (404, vec![], String::new()),
        }
    });
    *base.lock().unwrap() = url.clone();
    url
}

/// Cancel stops a waiting sign-in at once, also when the learner starts
/// the next one right away; that one runs, and its approval signs in and
/// syncs.
#[test]
fn a_cancelled_sign_in_stops_and_the_next_one_runs() {
    let approved = Arc::new(AtomicBool::new(false));
    let url = issuer(approved.clone());
    let (h, mut events, dir) = worker(&url, false);
    h.sign_in("ann".into(), 1);
    match next(&mut events, 5.0) {
        Some(Event::Prompt(1, Prompt::DeviceCode { code, .. })) => assert_eq!(code, "WXYZ"),
        other => panic!("a device code, not {other:?}"),
    }
    h.cancel_sign_in(1);
    h.sign_in("ann".into(), 2);
    match next(&mut events, 1.0) {
        Some(Event::SignedIn(1, Err(e))) => assert_eq!(e, CANCELLED),
        other => panic!("the first attempt cancelled, not {other:?}"),
    }
    assert!(matches!(
        next(&mut events, 2.0),
        Some(Event::Prompt(2, Prompt::DeviceCode { .. }))
    ));
    approved.store(true, Ordering::SeqCst);
    match next(&mut events, 3.0) {
        Some(Event::SignedIn(2, Ok(()))) => {}
        other => panic!("signed in, not {other:?}"),
    }
    let acct = Account::open(dir.0.clone()).unwrap();
    assert_eq!(acct.cfg.account.as_deref(), Some("acct-1"));
    assert_eq!(acct.cfg.user.as_deref(), Some("ann"));
    // Signed in, the worker syncs at once (this server has no sync).
    assert!(matches!(next(&mut events, 2.0), Some(Event::Started)));
}

/// The sync worker writes on its own connection to the database. After
/// its sync, Browse, the deck list, and the study session show what it
/// wrote: the core's index follows the commits of another connection.
#[gpui_kit::test]
fn the_screens_show_what_the_sync_connection_wrote(cx: &mut TestAppContext) {
    use crate::app::Route;
    use crate::screens::browse::BrowseView;
    let mut h = super::open(cx);
    let mut worker = Account::open(h.dir.0.join("account"))
        .unwrap()
        .open_store()
        .unwrap();
    let synced = |h: &mut super::Harness| {
        h.state
            .update(h.cx, |s, cx| s.on_sync_event(Event::Finished(Ok(())), cx));
        h.run();
    };

    h.go(Route::Browse(None));
    let browse = h.page::<BrowseView>();
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 2);
    let pkg = super::plain_deck("test/pulled", "Pulled", "p", 3).write(&h.dir.0.join("pulled"));
    let prepared = inza_core::import::prepare_path(pkg).unwrap();
    worker.apply_import(&prepared, &Default::default()).unwrap();
    synced(&mut h);
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 5);
    let decks = h.state.read_with(h.cx, |s, _| {
        s.overview
            .decks
            .iter()
            .map(|d| (d.deck.id.clone(), d.counts.new))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        decks,
        [("test/keys".to_string(), 2), ("test/pulled".to_string(), 3)]
    );

    h.go(Route::Study(None));
    let study = h.study();
    let due = |h: &mut super::Harness| study.read_with(h.cx, |s, _| crate::state::due(&s.counts()));
    assert_eq!(due(&mut h), 5);
    let shown = h.card().0.unwrap();
    let other = ["test/pulled:p-002:", "test/pulled:p-001:"]
        .into_iter()
        .find(|c| *c != shown)
        .unwrap();
    worker.suspend(&[other.to_string()], true).unwrap();
    synced(&mut h);
    assert_eq!(due(&mut h), 4);
    assert_eq!(
        h.card().0.as_deref(),
        Some(shown.as_str()),
        "the card stays"
    );
}

/// What the app shows: a stale sign-in event (from a cancelled attempt)
/// changes nothing; Offline and other failures read differently.
#[gpui_kit::test]
fn the_app_ignores_events_of_a_cancelled_sign_in(cx: &mut TestAppContext) {
    let dir = TempDir::new();
    let acct = Account::open(dir.0.clone()).unwrap();
    let store = acct.open_store().unwrap();
    let state = cx.new(|cx| AppState::new(store, acct, false, cx));
    state.update(cx, |s, cx| {
        s.sign_in("ann".into(), cx);
        s.cancel_sign_in(cx);
        s.sign_in("ann".into(), cx);
        s.on_sync_event(Event::SignedIn(1, Err(CANCELLED.into())), cx);
        assert_eq!(s.sync_status.signing_in, Some(2));
        assert_eq!(s.sync_status.sign_in_error, None);
        s.on_sync_event(
            Event::Prompt(1, Prompt::OpenUrl("http://127.0.0.1:18600/old".into())),
            cx,
        );
        assert!(s.sync_status.prompt.is_none());
        s.on_sync_event(Event::SignedIn(2, Err("denied".into())), cx);
        assert_eq!(s.sync_status.signing_in, None);
        assert_eq!(s.sync_status.sign_in_error.as_deref(), Some("denied"));
    });
    assert!(cx.opened_url().is_none(), "no browser for a stale prompt");

    state.update(cx, |s, cx| {
        s.account().cfg.access_token = Some("t".into());
        s.on_sync_event(Event::Started, cx);
        assert_eq!(crate::app::sync_badge(s).0, "Syncing…");
        let offline = SyncError::new(SyncErrorKind::Offline, "Cannot reach the server");
        s.on_sync_event(Event::Finished(Err(offline)), cx);
        assert_eq!(crate::app::sync_badge(s).0, "Offline");
        let failed = SyncError::new(SyncErrorKind::NeedsAction, "Sign in again.");
        s.on_sync_event(Event::Finished(Err(failed)), cx);
        assert_eq!(crate::app::sync_badge(s).0, "Not synced");
        s.on_sync_event(Event::Finished(Ok(())), cx);
        assert_eq!(crate::app::sync_badge(s).0, "Synced");
        assert!(s.sync_status.error.is_none());
    });
}

/// The learner signs out while a token refresh waits for the issuer: the
/// refreshed token is not kept, so the sign-out holds, also on disk.
#[test]
fn a_sign_out_during_a_token_refresh_holds() {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let asked = Arc::new(AtomicBool::new(false));
    let a = asked.clone();
    let url = serve(move |_, path| {
        if path != "/token" {
            return (404, vec![], String::new());
        }
        a.store(true, Ordering::SeqCst);
        let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(10));
        json(
            serde_json::json!({"access_token": "new", "refresh_token": "rt-2", "expires_in": 3600}),
        )
    });
    let dir = TempDir::new();
    let mut acct = Account::open(dir.0.clone()).unwrap();
    acct.update(|c| {
        c.server = Some(url.clone());
        c.access_token = Some("old".into());
        c.refresh_token = Some("rt-1".into());
        c.expires_at = Some(0);
        c.token_endpoint = Some(format!("{url}/token"));
        c.client_id = Some("inza-desktop-test".into());
        Ok(())
    })
    .unwrap();
    let acct = Arc::new(Mutex::new(acct));
    let refresh = std::thread::spawn({
        let acct = acct.clone();
        move || crate::net::access_token(&acct)
    });
    let end = Instant::now() + Duration::from_secs(10);
    while !asked.load(Ordering::SeqCst) {
        assert!(Instant::now() < end, "no refresh");
        std::thread::sleep(Duration::from_millis(5));
    }
    acct.lock()
        .unwrap()
        .update(crate::account::Config::sign_out)
        .unwrap();
    go.send(()).unwrap();
    let r = refresh.join().unwrap();
    assert!(r.is_err(), "{r:?}");
    assert!(!acct.lock().unwrap().signed_in());
    assert!(!Account::open(dir.0.clone()).unwrap().signed_in());
}

/// The server refuses a token that this computer's clock thinks is fresh
/// (the clock was set back, or the issuer revoked it): with a refresh
/// token, the worker gets a new token and syncs again, instead of asking
/// the learner to sign in again.
#[test]
fn a_refused_fresh_token_is_refreshed_once() {
    let url = serve_auth(|_, path, auth| match path {
        "/token" => json(serde_json::json!({"access_token": "new", "expires_in": 3600})),
        "/v1/sync" if auth == "Bearer new" => (503, vec![], String::new()),
        "/v1/sync" => (401, vec![], String::new()),
        _ => (404, vec![], String::new()),
    });
    let dir = TempDir::new();
    let mut acct = Account::open(dir.0.clone()).unwrap();
    acct.update(|c| {
        c.server = Some(url.clone());
        c.access_token = Some("old".into());
        c.refresh_token = Some("rt".into());
        c.expires_at = Some(crate::format::now_ms() / 1000 + 3600);
        c.token_endpoint = Some(format!("{url}/token"));
        c.client_id = Some("inza-desktop-test".into());
        Ok(())
    })
    .unwrap();
    let (_h, mut events) = sync::start(Arc::new(Mutex::new(acct)));
    let (e, _) = finished(&mut events, 5.0);
    assert_eq!(e.kind, SyncErrorKind::Failed, "{e:?}");
    assert!(e.message.contains("503"), "{e:?}");
    let acct = Account::open(dir.0.clone()).unwrap();
    assert_eq!(acct.cfg.access_token.as_deref(), Some("new"));
}
