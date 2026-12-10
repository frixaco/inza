//! Sign-in and sync failures against a mock server: `Retry-After` (in
//! seconds and as an HTTP date), retries, the token refresh, the device
//! flow (RFC 8628), and which account a profile may sign in to.

mod common;

use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use common::mock::{Mock, Req, Resp};
use common::{Env, error_of, json, stdout};
use serde_json::{Value, json};

fn now_s() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A profile signed in to `url` with a refreshable token `old`.
fn signed_in(e: &Env, url: &str, expires_at: i64) {
    e.set_config(
        "profile",
        &json!({
            "server": url,
            "account": "acc",
            "token": {
                "access_token": "old",
                "refresh_token": "rt",
                "expires_at": expires_at,
                "token_endpoint": format!("{url}/token"),
                "client_id": "cid",
            }
        }),
    );
}

fn is_sync(r: &Req) -> bool {
    r.path.starts_with("/v1/sync")
}

fn bearer(r: &Req) -> &str {
    r.header("authorization").unwrap_or_default()
}

/// Answers the sync requests in turn with `answers` (the last one again
/// after the end).
fn sync_answers(answers: Vec<Resp>) -> impl Fn(&Req) -> Resp {
    let n = AtomicUsize::new(0);
    let answers: Vec<_> = answers.into_iter().map(Arc::new).collect();
    move |r| {
        if !is_sync(r) {
            return Resp::status(404);
        }
        let i = n.fetch_add(1, Ordering::SeqCst).min(answers.len() - 1);
        let a = &answers[i];
        Resp {
            status: a.status,
            headers: a.headers.clone(),
            body: a.body.clone(),
        }
    }
}

#[test]
fn a_long_retry_after_ends_the_sync_at_once() {
    let later = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(600));
    // Just over the 60 s limit, a long wait, and an HTTP date.
    for (value, wait) in [("61", "61 s"), ("120", "120 s"), (later.as_str(), "59")] {
        let m = Mock::start(sync_answers(vec![
            Resp::status(429).header("retry-after", value),
        ]));
        let e = Env::new();
        signed_in(&e, &m.url, now_s() + 3600);
        let t = Instant::now();
        let msg = e.err(&["sync"], "network");
        assert!(
            msg.contains("HTTP 429") && msg.contains(&format!("wait {wait}")),
            "{value}: {msg}"
        );
        assert!(t.elapsed() < Duration::from_secs(5), "{value}: it waited");
        assert_eq!(m.requests().iter().filter(|r| is_sync(r)).count(), 1);
    }
}

#[test]
fn a_short_retry_after_and_server_errors_are_retried() {
    let m = Mock::start(sync_answers(vec![
        Resp::status(429).header("retry-after", "2"),
        Resp::status(503),
        Resp::status(426),
    ]));
    let e = Env::new();
    signed_in(&e, &m.url, now_s() + 3600);
    let o = e.run(&["sync", "--json"]);
    let msg = error_of(&o, &["sync"], "update_required");
    assert!(msg.contains("stay queued"), "{msg}");
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(stderr.contains("retrying in"), "{stderr}");
    let s: Vec<Req> = m.requests().into_iter().filter(is_sync).collect();
    assert_eq!(s.len(), 3);
    let gap = s[1].at - s[0].at;
    assert!(
        gap >= Duration::from_millis(1900) && gap < Duration::from_secs(8),
        "Retry-After 2 waited {gap:?}"
    );
}

#[test]
fn a_refused_token_is_refreshed_once() {
    let m = Mock::start(|r| match r.path.as_str() {
        "/token" => Resp::json(200, json!({"access_token": "new", "expires_in": 3600})),
        _ if is_sync(r) && bearer(r) == "Bearer new" => Resp::status(426),
        _ => Resp::status(401),
    });
    let e = Env::new();
    signed_in(&e, &m.url, now_s() + 3600);
    e.err(&["sync"], "update_required");
    let t = &m.to("/token")[0];
    assert_eq!(t.form("grant_type").as_deref(), Some("refresh_token"));
    assert_eq!(t.form("refresh_token").as_deref(), Some("rt"));
    assert_eq!(t.form("client_id").as_deref(), Some("cid"));
    // The new token is saved; the refresh token stays when none came back.
    let tok = &e.config("profile")["token"];
    assert_eq!(tok["access_token"], "new");
    assert_eq!(tok["refresh_token"], "rt");
    assert!(tok["expires_at"].as_i64().unwrap() > now_s() + 3000);

    // A second refusal ends the sync: no refresh loop.
    let m = Mock::start(|r| match r.path.as_str() {
        "/token" => Resp::json(200, json!({"access_token": "new"})),
        _ => Resp::status(401),
    });
    let e = Env::new();
    signed_in(&e, &m.url, now_s() + 3600);
    let msg = e.err(&["sync"], "auth");
    assert!(msg.contains("inza login"), "{msg}");
    assert_eq!(m.to("/token").len(), 1);
}

#[test]
fn an_expired_token_is_refreshed_before_the_sync() {
    let m = Mock::start(|r| match r.path.as_str() {
        "/token" => Resp::json(200, json!({"access_token": "new", "refresh_token": "rt2"})),
        _ if is_sync(r) && bearer(r) == "Bearer new" => Resp::status(426),
        _ => Resp::status(401),
    });
    let e = Env::new();
    signed_in(&e, &m.url, now_s() - 10);
    e.err(&["sync"], "update_required");
    let reqs = m.requests();
    assert_eq!(
        reqs[0].path,
        "/token",
        "{:?}",
        reqs.iter().map(|r| &r.path).collect::<Vec<_>>()
    );
    assert!(
        reqs.iter()
            .filter(|r| is_sync(r))
            .all(|r| bearer(r) == "Bearer new")
    );
    assert_eq!(e.config("profile")["token"]["refresh_token"], "rt2");
}

#[test]
fn a_failed_refresh_is_auth_only_when_the_issuer_refuses() {
    for (answer, kind) in [
        (Resp::json(400, json!({"error": "invalid_grant"})), "auth"),
        (Resp::json(401, json!({"error": "invalid_client"})), "auth"),
        (Resp::status(500), "network"),
    ] {
        let status = answer.status;
        let answer = Arc::new(answer);
        let m = Mock::start(move |r| match r.path.as_str() {
            "/token" => Resp {
                status: answer.status,
                headers: answer.headers.clone(),
                body: answer.body.clone(),
            },
            _ => Resp::status(401),
        });
        let e = Env::new();
        signed_in(&e, &m.url, now_s() - 10);
        let before = e.config("profile");
        let msg = e.err(&["sync"], kind);
        if kind == "auth" {
            assert!(msg.contains("inza login"), "{status}: {msg}");
        }
        // Nothing reached the sync endpoint, and the sign-in is unchanged.
        assert!(!m.requests().iter().any(is_sync), "{status}");
        assert_eq!(e.config("profile"), before);
    }

    // Without a refresh token, an expired sign-in needs `inza login`.
    let m = Mock::start(|_| Resp::status(401));
    let e = Env::new();
    e.set_config(
        "profile",
        &json!({"server": m.url, "account": "acc", "token": {"access_token": "old", "expires_at": 1}}),
    );
    let msg = e.err(&["sync"], "auth");
    assert!(msg.contains("expired"), "{msg}");
    assert!(m.requests().is_empty());
}

/// An issuer with device authorization at `{url}/issuer`, and `/v1/api/me`
/// for the token `at`. `token` answers the polls in turn; `oidc` serves the
/// OpenID metadata, else only the RFC 8414 location has it.
fn device_server(token: Vec<Resp>, oidc: bool) -> Mock {
    device_server_with(
        json!({
            "device_code": "dc",
            "user_code": "UC-1",
            "verification_uri": "https://v.example/device",
            "expires_in": 60,
            "interval": 1,
        }),
        token,
        oidc,
    )
}

/// [`device_server`] with this answer to the device authorization.
fn device_server_with(device: Value, token: Vec<Resp>, oidc: bool) -> Mock {
    let token: Vec<_> = token.into_iter().map(Arc::new).collect();
    let n = AtomicUsize::new(0);
    let url = Arc::new(std::sync::OnceLock::<String>::new());
    let base = url.clone();
    let m = Mock::start(move |r| {
        let u = base.get().unwrap();
        let meta = || {
            Resp::json(
                200,
                json!({
                    "token_endpoint": format!("{u}/issuer/token"),
                    "device_authorization_endpoint": format!("{u}/issuer/device"),
                }),
            )
        };
        match r.path.as_str() {
            "/.well-known/oauth-protected-resource" => Resp::json(
                200,
                json!({"resource": format!("{u}/res"), "authorization_servers": [format!("{u}/issuer/")]}),
            ),
            "/issuer/.well-known/openid-configuration" if oidc => meta(),
            "/.well-known/oauth-authorization-server/issuer" => meta(),
            "/issuer/device" => Resp::json(200, device.clone()),
            "/issuer/token" => {
                let i = n.fetch_add(1, Ordering::SeqCst).min(token.len() - 1);
                let a = &token[i];
                Resp {
                    status: a.status,
                    headers: a.headers.clone(),
                    body: a.body.clone(),
                }
            }
            "/v1/api/me" if bearer(r) == "Bearer at" => {
                Resp::json(200, json!({"account": "acc-d"}))
            }
            _ => Resp::status(404),
        }
    });
    url.set(m.url.clone()).unwrap();
    m
}

fn oauth(error: &str) -> Resp {
    Resp::json(400, json!({"error": error}))
}

#[test]
fn device_flow_polls_until_the_sign_in_is_confirmed() {
    let m = device_server(
        vec![
            oauth("authorization_pending"),
            oauth("slow_down"),
            Resp::json(
                200,
                json!({"access_token": "at", "refresh_token": "rt2", "expires_in": 3600}),
            ),
        ],
        true,
    );
    let e = Env::new();
    let o = e.run(&["login", "--server", &m.url, "--client-id", "cid", "--json"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(json(&o), json!({"server": m.url, "account": "acc-d"}));
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(
        stderr.contains("https://v.example/device") && stderr.contains("UC-1"),
        "{stderr}"
    );

    let d = &m.to("/issuer/device")[0];
    assert_eq!(d.form("client_id").as_deref(), Some("cid"));
    assert!(
        d.form("scope")
            .unwrap()
            .split(' ')
            .any(|s| s == "offline_access")
    );
    assert_eq!(d.form("resource"), Some(format!("{}/res", m.url)));
    let polls = m.to("/issuer/token");
    assert_eq!(polls.len(), 3);
    for p in &polls {
        assert_eq!(
            p.form("grant_type").as_deref(),
            Some("urn:ietf:params:oauth:grant-type:device_code")
        );
        assert_eq!(p.form("device_code").as_deref(), Some("dc"));
    }
    // The interval, then 5 s more after `slow_down` (RFC 8628 §3.5).
    let (g1, g2) = (polls[1].at - polls[0].at, polls[2].at - polls[1].at);
    assert!(
        g1 >= Duration::from_millis(900) && g1 < Duration::from_secs(3),
        "{g1:?}"
    );
    assert!(g2 >= Duration::from_millis(5900), "{g2:?}");

    let c = e.config("profile");
    assert_eq!(c["account"], "acc-d");
    assert_eq!(c["server"], m.url.as_str());
    assert_eq!(c["token"]["refresh_token"], "rt2");
    assert_eq!(c["token"]["client_id"], "cid");
    assert_eq!(
        c["token"]["token_endpoint"],
        format!("{}/issuer/token", m.url)
    );
}

#[test]
fn device_flow_keeps_polling_after_a_server_error_and_stops_when_denied() {
    // The metadata only at the RFC 8414 location.
    let m = device_server(vec![Resp::status(503), oauth("access_denied")], false);
    let e = Env::new();
    let msg = e.err(&["login", "--server", &m.url, "--client-id", "cid"], "auth");
    assert!(msg.contains("denied"), "{msg}");
    let polls = m.to("/issuer/token");
    assert_eq!(polls.len(), 2);
    // A server error doubles the interval.
    assert!(polls[1].at - polls[0].at >= Duration::from_millis(1900));
    assert!(!e.profile_dir("profile").join("config.json").exists());

    let m = device_server(vec![oauth("expired_token")], true);
    let msg = e.err(&["login", "--server", &m.url, "--client-id", "cid"], "auth");
    assert!(msg.contains("expired"), "{msg}");

    // The issuer needs a client ID; --account is for the development
    // issuer only.
    let msg = e.err(&["login", "--server", &m.url], "usage");
    assert!(msg.contains("--client-id"), "{msg}");
    e.err(&["login", "--server", &m.url, "--account", "x"], "usage");
}

#[test]
fn a_hostile_issuer_cannot_crash_the_sign_in_or_write_to_the_terminal() {
    // An endless code lifetime, and escape sequences (OSC 52 sets the
    // clipboard) in every text the issuer sends.
    let esc = "\u{1b}]52;c;cHduZWQ=\u{7}\u{1b}[2J\r\u{9b}31m";
    let m = device_server_with(
        json!({
            "device_code": "dc",
            "user_code": format!("UC{esc}"),
            "verification_uri": format!("https://v.example/{esc}"),
            "expires_in": u64::MAX,
            "interval": 1,
        }),
        vec![Resp::json(
            400,
            json!({"error": format!("bad{esc}"), "error_description": esc}),
        )],
        true,
    );
    let e = Env::new();
    let o = e.run(&["login", "--server", &m.url, "--client-id", "cid"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("sign-in failed: bad"), "{err}");
    assert!(
        !err.contains(['\u{1b}', '\u{7}', '\r', '\u{9b}']),
        "the issuer's text reached the terminal: {err:?}"
    );
    assert_eq!(m.to("/issuer/token").len(), 1);

    // An account name from the server.
    let m = Mock::start(move |r| match r.path.as_str() {
        "/v1/api/me" => Resp::json(200, json!({"account": format!("a{esc}")})),
        _ => Resp::status(404),
    });
    let e = Env::new();
    for args in [
        &["--server", &m.url, "login", "--token", "t"][..],
        &["status"],
    ] {
        let o = e.run(args);
        assert!(o.status.success(), "{args:?}");
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(
            !out.contains(['\u{1b}', '\u{7}', '\r', '\u{9b}']),
            "{args:?}: {out:?}"
        );
    }
}

#[test]
fn a_token_from_stdin_stays_out_of_the_arguments() {
    let m = me_server();
    let e = Env::new();
    let o = e.run_in(
        "profile",
        &["--server", &m.url, "login", "--token", "-", "--json"],
        Some("t-alice\n"),
    );
    assert!(o.status.success(), "{}", stdout(&o));
    assert_eq!(json(&o)["account"], "alice");
    assert_eq!(bearer(&m.to("/v1/api/me")[0]), "Bearer t-alice");
    assert_eq!(e.config("profile")["token"]["access_token"], "t-alice");
    // Empty input is not a token.
    let o = e.run_in(
        "profile",
        &["--server", &m.url, "login", "--token", "-", "--json"],
        Some(""),
    );
    error_of(&o, &["login", "--token", "-"], "usage");
}

#[test]
fn an_issuer_without_device_authorization_needs_a_token() {
    let url = Arc::new(std::sync::OnceLock::<String>::new());
    let base = url.clone();
    let m = Mock::start(move |r| {
        let u = base.get().unwrap();
        match r.path.as_str() {
            "/.well-known/oauth-protected-resource" => {
                Resp::json(200, json!({"authorization_servers": [format!("{u}/idp")]}))
            }
            "/idp/.well-known/openid-configuration" => {
                Resp::json(200, json!({"token_endpoint": format!("{u}/idp/token")}))
            }
            _ => Resp::status(404),
        }
    });
    url.set(m.url.clone()).unwrap();
    let e = Env::new();
    let msg = e.err(&["login", "--server", &m.url], "usage");
    assert!(msg.contains("--token"), "{msg}");
}

/// `/v1/api/me` names the account of each token: `t-<account>`.
fn me_server() -> Mock {
    Mock::start(
        |r| match (r.path.as_str(), bearer(r).strip_prefix("Bearer t-")) {
            ("/v1/api/me", Some(acc)) => Resp::json(200, json!({"account": acc})),
            _ => Resp::status(401),
        },
    )
}

#[test]
fn a_profile_signs_in_to_one_account_on_one_server() {
    let m = me_server();
    let e = Env::new();
    let msg = e.err(&["--server", &m.url, "login", "--token", "bad"], "auth");
    assert!(msg.contains("inza login"), "{msg}");
    assert!(!e.profile_dir("profile").join("config.json").exists());

    let v = e.ok(&["--server", &m.url, "login", "--token", "t-alice"]);
    assert_eq!(v["account"], "alice");
    let c = e.config("profile");
    assert_eq!(
        (c["account"].as_str(), c["token"]["access_token"].as_str()),
        (Some("alice"), Some("t-alice"))
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(e.profile_dir("profile").join("config.json")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    // The local store is alice's replica: another account, or another
    // server, needs another profile. Signing out does not change that.
    let msg = e.err(&["login", "--token", "t-bob"], "usage");
    assert!(msg.contains("another --profile"), "{msg}");
    let other = me_server();
    e.err(
        &["--server", &other.url, "login", "--token", "t-alice"],
        "usage",
    );
    assert!(other.requests().is_empty(), "refused before the sign-in");
    let msg = e.err(&["--server", &other.url, "sync"], "usage");
    assert!(msg.contains("another --profile"), "{msg}");
    assert_eq!(e.ok(&["logout"])["signed_out"], true);
    assert_eq!(e.ok(&["status"])["signed_in"], false);
    e.err(&["sync"], "auth");
    e.err(&["login", "--token", "t-bob"], "usage");
    assert_eq!(e.config("profile")["account"], "alice");
    // The same account signs in again.
    e.ok(&["login", "--token", "t-alice"]);
    let s = e.ok(&["status"]);
    assert_eq!(
        (s["account"].as_str(), s["signed_in"].as_bool()),
        (Some("alice"), Some(true))
    );
    assert_eq!(s["server"], Value::String(m.url.clone()));
}

#[test]
fn a_rate_limited_sign_in_says_how_long_to_wait() {
    // The API shares the account's rate limit with sync (SYNC_DESIGN §9.7).
    let m = Mock::start(|_| {
        Resp::json(
            429,
            json!({"kind": "rate_limited", "message": "too many requests"}),
        )
        .header("retry-after", "7")
    });
    let e = Env::new();
    let msg = e.err(&["--server", &m.url, "login", "--token", "t-a"], "network");
    assert!(
        msg.contains("HTTP 429") && msg.contains("try again in 7 s"),
        "{msg}"
    );
    assert!(!e.profile_dir("profile").join("config.json").exists());
}

#[test]
fn a_broken_or_endless_answer_is_a_network_error() {
    for (name, resp) in [
        (
            "garbage",
            Resp {
                status: 200,
                headers: vec![(
                    "content-type".into(),
                    "application/vnd.inza.sync+cbor".into(),
                )],
                body: b"\xff\x00not cbor".to_vec(),
            },
        ),
        (
            "html",
            Resp {
                status: 200,
                headers: vec![("content-type".into(), "text/html".into())],
                body: b"<html>captive portal</html>".to_vec(),
            },
        ),
        (
            "huge",
            Resp {
                status: 200,
                headers: vec![(
                    "content-type".into(),
                    "application/vnd.inza.sync+cbor".into(),
                )],
                // Over the 16 MiB of SYNC_DESIGN §8.6.
                body: vec![0; 17 * 1024 * 1024],
            },
        ),
    ] {
        let m = Mock::start(sync_answers(vec![resp]));
        let e = Env::new();
        signed_in(&e, &m.url, now_s() + 3600);
        let msg = e.err(&["sync"], "network");
        assert!(msg.contains(&m.url), "{name}: {msg}");
        if name == "huge" {
            assert!(msg.contains("larger than 16 MiB"), "{msg}");
        }
        // The same server sends the same answer again: no retry.
        assert_eq!(m.requests().len(), 1, "{name}");
    }
}

#[test]
fn a_waiting_sync_never_sends_a_token_to_another_server() {
    let a = Mock::start(sync_answers(vec![Resp::status(426)]));
    let b = Mock::start(sync_answers(vec![Resp::status(426)]));
    let e = Env::new();
    signed_in(&e, &a.url, now_s() + 3600);
    e.ok(&["deck", "create", "me/x", "X"]);
    // Another command holds the sync lock. The sync starts and waits for
    // it; meanwhile the profile signs in to server b.
    let lock = std::fs::File::create(e.profile_dir("profile").join("sync.lock")).unwrap();
    lock.lock().unwrap();
    let mut run = e
        .command("profile", &["sync", "--json"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(run.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    assert!(line.starts_with("Waiting for another"), "{line}");
    e.set_config(
        "profile",
        &json!({
            "server": b.url,
            "account": "acc",
            "token": {"access_token": "token-for-b"}
        }),
    );
    lock.unlock().unwrap();
    assert_eq!(run.wait().unwrap().code(), Some(1));
    assert!(a.requests().is_empty(), "server a got a request");
    let to_b = b.requests();
    assert!(
        !to_b.is_empty() && to_b.iter().all(|r| bearer(r) == "Bearer token-for-b"),
        "{to_b:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_closed_stderr_does_not_stop_a_sync() {
    use std::os::fd::{FromRawFd, OwnedFd};
    // `inza sync 2>&1 | head -1`: the reader is gone before the retry line.
    let m = Mock::start(sync_answers(vec![Resp::status(503), Resp::status(426)]));
    let e = Env::new();
    signed_in(&e, &m.url, now_s() + 3600);
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    drop(read);
    let o = e
        .command("profile", &["sync", "--json"])
        .stdout(Stdio::piped())
        .stderr(write)
        .output()
        .unwrap();
    error_of(&o, &["sync"], "update_required");
    assert_eq!(m.requests().iter().filter(|r| is_sync(r)).count(), 2);
}

#[test]
fn a_logout_waits_for_a_sync_that_refreshes_the_token() {
    let e = Env::new();
    signed_in(&e, "http://127.0.0.1:9", now_s() + 3600);
    // A sync holds the lock and will save a refreshed token at its end.
    let lock = std::fs::File::create(e.profile_dir("profile").join("sync.lock")).unwrap();
    lock.lock().unwrap();
    let mut run = e
        .command("profile", &["logout", "--json"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(run.stderr.take().unwrap());
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    assert!(line.starts_with("Waiting for another"), "{line}");
    let mut refreshed = e.config("profile");
    refreshed["token"]["access_token"] = "refreshed".into();
    e.set_config("profile", &refreshed);
    lock.unlock().unwrap();
    assert_eq!(run.wait().unwrap().code(), Some(0));
    let c = e.config("profile");
    assert!(c.get("token").is_none(), "{c}");
    assert_eq!(c["account"], "acc");
}
