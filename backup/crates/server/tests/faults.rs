//! Fault tests: a slow, hung, restarted or failing Postgres and MinIO,
//! and slow or broken clients. Postgres and MinIO are reached through a
//! [`Proxy`] that adds latency, holds traffic, or cuts connections.

mod common;

use std::time::{Duration, Instant};

use common::*;
use inza_core::core_hooks as hooks;
use inza_sync::cbor;
use inza_sync::device::Device;
use inza_sync::event::Body;
use inza_sync::types::RecordKey;

const NOTE: u16 = inza_core::schema::DECK;

fn text(s: &str) -> Vec<u8> {
    cbor::enc(ciborium::value::Value::Text(s.into()))
}

fn create(d: &mut Device, id: &str) {
    d.commit(
        vec![Body::RecordCreate {
            key: RecordKey::new(NOTE, id),
            fields: vec![(1, text(id)), (2, text("back"))],
            tags: vec!["t".into()],
        }],
        false,
    )
    .unwrap();
}

/// A server whose Postgres connections go through a proxy.
fn proxied_server() -> (Proxy, TestServer) {
    let proxy = Proxy::start(infra().pg_port.parse().unwrap());
    let (name, _) = new_database();
    let url = proxy.pg_url(&name);
    let ts = TestServer::start_with(Options {
        db: Some((name, url)),
        ..Options::default()
    });
    (proxy, ts)
}

/// A push of 1000 events made one round trip to Postgres per statement,
/// about 13 per event, all while it held the account lock: with 1 ms to the
/// database (a database on another host), 13 s and more. The transaction
/// now caches reads and sends its writes in batches. The test counts the
/// statements (each one round trip), so a busy machine does not change
/// the result.
#[test]
fn a_large_push_makes_few_round_trips_to_postgres() {
    let ts = TestServer::start();
    let tok = ts.token("latency");
    let mut a = device(hooks(), 1);
    create(&mut a, "first");
    sync_done(&mut a, &mut ts.transport(&tok));
    for i in 0..1000 {
        create(&mut a, &format!("n{i}"));
    }
    ts.psql("CREATE EXTENSION IF NOT EXISTS pg_stat_statements");
    let this_db = "(SELECT oid FROM pg_database WHERE datname = current_database())";
    ts.psql(&format!("SELECT pg_stat_statements_reset(0, {this_db}, 0)"));
    sync_done(&mut a, &mut ts.transport(&tok));
    let statements: u64 = ts
        .psql(&format!(
            "SELECT sum(calls) FROM pg_stat_statements WHERE dbid = {this_db}"
        ))
        .parse()
        .unwrap();
    eprintln!("1000 events: {statements} statements");
    assert!(statements < 100, "1000 events: {statements} statements");
    assert_eq!(
        ts.psql("SELECT count(*) FROM events WHERE account_id = 'latency'"),
        "1001"
    );
    let mut b = device(hooks(), 2);
    sync_done(&mut b, &mut ts.transport(&tok));
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
}

// ---- slow and broken clients ----

fn short_timeouts() -> inza_server::config::Timeouts {
    inza_server::config::Timeouts {
        header_read: Duration::from_secs(1),
        body_idle: Duration::from_secs(1),
        body_deadline: Duration::from_secs(3),
        ws_ping: Duration::from_millis(300),
        ws_send: Duration::from_secs(1),
        db_query: Duration::from_secs(2),
        s3_request: Duration::from_secs(2),
        ..Default::default()
    }
}

/// A connection whose reads wait long enough that a server which never
/// closes it is told apart from one that closes it after its timeouts.
fn tcp(ts: &TestServer) -> std::net::TcpStream {
    let s = std::net::TcpStream::connect(ts.url.trim_start_matches("http://")).unwrap();
    s.set_read_timeout(Some(CLIENT_WAIT)).unwrap();
    s
}

/// How long a test client waits for the server to close a connection.
const CLIENT_WAIT: Duration = Duration::from_secs(30);
/// The bound for a close that [`short_timeouts`] cause: well above the
/// timeouts (a busy machine is slow), well below [`CLIENT_WAIT`].
const CLOSED_WITHIN: Duration = Duration::from_secs(15);

/// Reads until the server closes the connection. Returns what it sent and
/// how long it took.
fn until_closed(s: &mut std::net::TcpStream) -> (String, Duration) {
    use std::io::Read;
    let t = Instant::now();
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
    }
    (String::from_utf8_lossy(&out).to_string(), t.elapsed())
}

fn healthy(ts: &TestServer) -> bool {
    ts.http
        .get(format!("{}/healthz", ts.url))
        .timeout(Duration::from_secs(10))
        .send()
        .is_ok_and(|r| r.status().is_success())
}

/// Before, a client that sent half its headers, or nothing, or a body
/// that never ended, held its connection for ever: `axum::serve` sets no
/// header timeout, and the body had no timeout. The clients run at once,
/// so the test waits for the longest timeout only.
#[test]
fn slow_silent_and_broken_clients_are_closed() {
    use std::io::Write;
    let ts = TestServer::start_with(Options {
        timeouts: short_timeouts(),
        ..Options::default()
    });
    let tok = ts.token("slow");
    let head = |len: usize| {
        format!(
            "POST /v1/sync HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {tok}\r\nContent-Type: application/vnd.inza.sync+cbor+zstd\r\nContent-Length: {len}\r\n\r\n"
        )
    };
    std::thread::scope(|sc| {
        let closed = |what: &'static str, mut s: std::net::TcpStream| {
            sc.spawn(move || {
                let (resp, took) = until_closed(&mut s);
                assert!(took < CLOSED_WITHIN, "{what} held {took:?}");
                assert!(!resp.starts_with("HTTP/1.1 5"), "{what}: {resp}");
            })
        };
        // Half the headers.
        let mut s = tcp(&ts);
        s.write_all(b"POST /v1/sync HTTP/1.1\r\nHost: x\r\n")
            .unwrap();
        closed("half headers", s);
        // Nothing at all.
        closed("a silent connection", tcp(&ts));
        // A body that stops.
        let mut s = tcp(&ts);
        s.write_all(head(1000).as_bytes()).unwrap();
        s.write_all(&[0u8; 10]).unwrap();
        closed("a stopped body", s);
        // A body that trickles, one byte in 300 ms: never idle, but past
        // the deadline.
        let mut s = tcp(&ts);
        s.write_all(head(100_000).as_bytes()).unwrap();
        sc.spawn(move || {
            let t = Instant::now();
            while s.write_all(b"x").is_ok() {
                assert!(
                    t.elapsed() < CLOSED_WITHIN,
                    "a trickling body was not stopped"
                );
                std::thread::sleep(Duration::from_millis(300));
            }
            let (resp, _) = until_closed(&mut s);
            assert!(!resp.starts_with("HTTP/1.1 5"), "{resp}");
        });
        // Many silent connections at once: the server keeps serving, and
        // closes them all.
        let mut many: Vec<_> = (0..300).map(|_| tcp(&ts)).collect();
        assert!(healthy(&ts));
        let t = Instant::now();
        for s in &mut many {
            until_closed(s);
            assert!(
                t.elapsed() < CLOSED_WITHIN,
                "silent connections held {:?}",
                t.elapsed()
            );
        }
    });

    // A sync body cut off by the client stores nothing.
    let mut a = device(hooks(), 3);
    for i in 0..50 {
        create(&mut a, &format!("cut{i}"));
    }
    let b = inza_sync::wire::encode(&a.build_request().unwrap());
    let mut s = tcp(&ts);
    s.write_all(
        format!(
            "POST /v1/sync HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {tok}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\r\n",
            b.content_type,
            b.bytes.len()
        )
        .as_bytes(),
    )
    .unwrap();
    s.write_all(&b.bytes[..b.bytes.len() / 2]).unwrap();
    s.shutdown(std::net::Shutdown::Write).unwrap();
    let (resp, _) = until_closed(&mut s);
    assert!(!resp.starts_with("HTTP/1.1 5"), "{resp}");
    assert_eq!(
        ts.psql("SELECT count(*) FROM events WHERE account_id = 'slow'"),
        "0"
    );
    sync_done(&mut a, &mut ts.transport(&tok));
    assert_eq!(
        ts.psql("SELECT count(*) FROM events WHERE account_id = 'slow'"),
        "50"
    );
}

/// Before, axum dropped the handler when the client went away during a
/// sync; the commit in the blocking task still happened, but the
/// notification after it did not, so other devices did not hear of the
/// change until their next sync.
#[test]
fn a_request_dropped_by_its_client_still_wakes_other_devices() {
    use std::io::Write;
    let (proxy, ts) = proxied_server();
    let tok = ts.token("dropped");
    let mut a = device(hooks(), 1);
    let mut b = device(hooks(), 2);
    let mut ws = try_open_ws(&ts, &tok).unwrap();
    ws_sync(&ts, &mut ws, &mut b);
    for i in 0..20 {
        create(&mut a, &format!("d{i}"));
    }
    // Slow: the client is gone long before the commit.
    proxy.set_delay(Duration::from_millis(50));
    let body = inza_sync::wire::encode(&a.build_request().unwrap());
    let mut s = tcp(&ts);
    s.write_all(
        format!(
            "POST /v1/sync HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {tok}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\r\n",
            body.content_type,
            body.bytes.len()
        )
        .as_bytes(),
    )
    .unwrap();
    s.write_all(&body.bytes).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    drop(s);
    assert!(
        ws_push(&ts, &mut ws, &mut b, Duration::from_secs(20)),
        "B was not woken"
    );
    proxy.set_delay(Duration::ZERO);
    // A retries and gets the same results.
    sync_done(&mut a, &mut ts.transport(&tok));
    sync_done(&mut b, &mut ts.transport(&tok));
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
    assert_eq!(
        ts.psql("SELECT count(*) FROM events WHERE account_id = 'dropped'"),
        "20"
    );
}

/// Before, a socket whose device vanished without a close stayed open
/// until its token expired, a client that stopped reading blocked its
/// socket's task for ever, and an account could open any number of
/// sockets.
#[test]
fn half_open_live_sockets_are_closed() {
    let ts = TestServer::start_with(Options {
        timeouts: short_timeouts(),
        ..Options::default()
    });
    let tok = ts.token("sockets");
    let hub = ts.state.hub().clone();

    // A socket that reads keeps answering pings and stays open.
    let mut d = device(hooks(), 1);
    let mut ws = try_open_ws(&ts, &tok).unwrap();
    ws_sync(&ts, &mut ws, &mut d);
    assert!(next_binary_within(&ts, &mut ws, Duration::from_secs(2)).is_none());
    assert_eq!(hub.sockets(), 1);
    ws_sync(&ts, &mut ws, &mut d);
    drop(ws);
    assert!(eventually(Duration::from_secs(10), || hub.sockets() == 0));

    // A socket that goes silent (half open: never read, so no pong) is
    // closed within three pings.
    let mut quiet = try_open_ws(&ts, &tok).unwrap();
    ws_sync(&ts, &mut quiet, &mut device(hooks(), 2));
    assert_eq!(hub.sockets(), 1);
    assert!(
        eventually(Duration::from_secs(10), || hub.sockets() == 0),
        "the silent socket is still open"
    );
    drop(quiet);
}

#[test]
fn live_socket_limits_and_floods() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message as Ws;
    let ts = TestServer::start_with(Options {
        rate: (5.0, 10.0),
        ..Options::default()
    });
    let tok = ts.token("sockets");
    let hub = ts.state.hub().clone();

    // At most 50 sockets per account; the next one gets 429.
    let mut open = Vec::new();
    while open.len() < inza_server::live::MAX_SOCKETS_PER_ACCOUNT {
        open.push(try_open_ws(&ts, &tok).unwrap());
    }
    assert_eq!(hub.sockets(), inza_server::live::MAX_SOCKETS_PER_ACCOUNT);
    assert_eq!(try_open_ws(&ts, &tok).err(), Some(429));
    // Another account is not affected.
    let other = ts.token("sockets-other");
    let mut o = try_open_ws(&ts, &other).unwrap();
    let mut od = device(hooks(), 3);
    ws_sync(&ts, &mut o, &mut od);
    drop(open);
    assert!(eventually(Duration::from_secs(5), || hub.sockets() == 1));
    let mut again = try_open_ws(&ts, &tok).unwrap();

    // A flood of requests: the rate limit closes the socket (§9.7: the
    // client falls back to POST, which answers 429 with Retry-After).
    let mut f = device(hooks(), 4);
    let req = inza_sync::wire::encode(&f.build_request().unwrap()).bytes;
    let closed = ts.rt.block_on(async {
        use futures_util::StreamExt;
        for _ in 0..200 {
            if again.send(Ws::Binary(req.clone().into())).await.is_err() {
                return true;
            }
        }
        loop {
            match tokio::time::timeout(Duration::from_secs(5), again.next()).await {
                Ok(Some(Ok(Ws::Close(Some(c))))) => return u16::from(c.code) == 1011,
                Ok(Some(Ok(_))) => continue,
                _ => return false,
            }
        }
    });
    assert!(closed, "the flood was not stopped");
    let r = f.sync(&mut ts.transport(&tok));
    assert!(matches!(&r, Ok(r) if r.backoff) || r.is_err(), "{r:?}");

    // Garbage, text, and a message over the size limit close the socket.
    for m in [
        Ws::Binary(vec![0xff, 0x00, 0x13].into()),
        Ws::Text("hello".into()),
        Ws::Binary(vec![0u8; inza_server::app::MAX_SYNC_BODY_BYTES + 1].into()),
    ] {
        let mut w = try_open_ws(&ts, &other).unwrap();
        let ended = ts.rt.block_on(async {
            use futures_util::StreamExt;
            let _ = w.send(m).await;
            loop {
                match tokio::time::timeout(Duration::from_secs(5), w.next()).await {
                    Ok(Some(Ok(Ws::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => return true,
                    Ok(Some(Ok(_))) => continue,
                    Err(_) => return false,
                }
            }
        });
        assert!(ended, "the socket stayed open");
    }
    assert!(healthy(&ts));
    ws_sync(&ts, &mut o, &mut od);
}

// ---- Postgres and MinIO faults ----

/// Postgres goes away (a restart or a failover cuts every connection),
/// then hangs (a frozen host keeps the connections open and never
/// answers). Requests fail in bounded time, the server serves again when
/// Postgres is back, and the LISTEN connection comes back so live sockets
/// get changes again.
#[test]
fn postgres_restart_and_hang_during_sync() {
    let proxy = Proxy::start(infra().pg_port.parse().unwrap());
    let (name, _) = new_database();
    let ts = TestServer::start_with(Options {
        db: Some((name.clone(), proxy.pg_url(&name))),
        timeouts: short_timeouts(),
        ..Options::default()
    });
    let tok = ts.token("pgfault");
    let mut a = device(hooks(), 1);
    let mut b = device(hooks(), 2);
    let mut ws = try_open_ws(&ts, &tok).unwrap();
    ws_sync(&ts, &mut ws, &mut b);
    create(&mut a, "before");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert!(ws_push(&ts, &mut ws, &mut b, Duration::from_secs(5)));

    // Down.
    proxy.cut(true);
    create(&mut a, "during");
    let t = Instant::now();
    let r = a.sync(&mut ts.transport(&tok));
    assert!(r.is_err(), "{r:?}");
    assert!(t.elapsed() < Duration::from_secs(45), "{:?}", t.elapsed());
    assert!(!healthy(&ts));

    // Back: the device's retry stores the event, and B hears of it.
    proxy.cut(false);
    assert!(
        eventually(Duration::from_secs(30), || a
            .sync(&mut ts.transport(&tok))
            .is_ok_and(|r| r.done)),
        "no sync after the restart"
    );
    assert!(healthy(&ts));
    create(&mut a, "after");
    let mut got = false;
    for _ in 0..3 {
        sync_done(&mut a, &mut ts.transport(&tok));
        if ws_push(&ts, &mut ws, &mut b, Duration::from_secs(5)) {
            got = true;
            break;
        }
    }
    assert!(got, "LISTEN did not come back");

    // Hung: a request fails after the statement timeout, not never.
    proxy.pause(true);
    create(&mut a, "hung");
    let t = Instant::now();
    let r = a.sync(&mut ts.transport(&tok));
    let took = t.elapsed();
    // A push registration too (it had no statement timeout).
    let t = Instant::now();
    let reg = ts
        .http
        .post(format!("{}/v1/push/register", ts.url))
        .bearer_auth(&tok)
        .json(&serde_json::json!({"device_id": uuid::Uuid::new_v4().to_string(), "platform": "apns", "token": "t"}))
        .timeout(CLIENT_WAIT)
        .send()
        .map(|r| r.status().as_u16());
    let reg_took = t.elapsed();
    proxy.pause(false);
    assert!(r.is_err(), "{r:?}");
    assert!(
        took < Duration::from_secs(15),
        "a hung database held {took:?}"
    );
    assert_eq!(reg.ok(), Some(500));
    assert!(
        reg_took < Duration::from_secs(15),
        "a hung database held a push registration {reg_took:?}"
    );
    assert!(
        eventually(Duration::from_secs(60), || a
            .sync(&mut ts.transport(&tok))
            .is_ok_and(|r| r.done)),
        "no sync after the hang"
    );
    sync_done(&mut b, &mut ts.transport(&tok));
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
    assert_eq!(
        ts.psql("SELECT count(*) FROM events WHERE account_id = 'pgfault'"),
        "4"
    );
}

/// MinIO down or hung: media and snapshot requests fail in bounded time;
/// sync, which does not need it, goes on; everything works again after.
#[test]
fn minio_down_or_hung() {
    let port: u16 = infra()
        .minio_endpoint
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let proxy = Proxy::start(port);
    let ts = TestServer::start_with(Options {
        s3_endpoint: Some(format!("http://127.0.0.1:{}", proxy.port)),
        timeouts: short_timeouts(),
        ..Options::default()
    });
    let tok = ts.token("s3fault");
    let mut a = device(hooks(), 1);
    create(&mut a, "x");
    sync_done(&mut a, &mut ts.transport(&tok));
    let timed = |rb: reqwest::blocking::RequestBuilder| {
        let t = Instant::now();
        let s = rb.bearer_auth(&tok).send().unwrap().status().as_u16();
        (s, t.elapsed())
    };
    let info = || timed(ts.http.get(format!("{}/v1/snapshot", ts.url)));

    // Hung while a snapshot is built (it is stored in S3).
    proxy.pause(true);
    let (status, took) = info();
    assert!(status >= 500, "hung: {status}");
    assert!(took < Duration::from_secs(20), "hung: took {took:?}");
    create(&mut a, "while-hung");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert!(healthy(&ts));
    proxy.pause(false);
    assert!(
        eventually(Duration::from_secs(30), || info().0 == 200),
        "no snapshot after the hang"
    );
    let hash = inza_sync::types::hex(&ts.transport(&tok).snapshot_info_pub().hash);
    let file = || timed(ts.http.get(format!("{}/v1/snapshot/{hash}", ts.url)));
    assert_eq!(file().0, 200);

    // Down while a device downloads the file.
    proxy.cut(true);
    let (status, took) = file();
    assert!(status >= 500, "down: {status}");
    assert!(took < Duration::from_secs(20), "down: took {took:?}");
    create(&mut a, "while-down");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert!(healthy(&ts));
    proxy.cut(false);
    assert!(
        eventually(Duration::from_secs(30), || file().0 == 200),
        "no file after the outage"
    );
}

// ---- notifications ----

/// NOTIFY fails (here: the role may not call pg_notify): sockets on this
/// instance still get the change. And the LISTEN connection is killed:
/// it comes back, and changes made meanwhile still reach the sockets.
#[test]
fn notify_failure_and_listen_reconnect() {
    let (name, _) = new_database();
    let role = format!("r_{name}");
    psql(
        "postgres",
        &format!("CREATE ROLE {role} LOGIN PASSWORD 'pw'"),
    );
    psql(
        "postgres",
        &format!("ALTER DATABASE {name} OWNER TO {role}"),
    );
    psql(&name, &format!("ALTER SCHEMA public OWNER TO {role}"));
    psql(
        &name,
        "REVOKE EXECUTE ON FUNCTION pg_notify(text, text) FROM PUBLIC",
    );
    for f in [
        "pg_control_system()",
        "pg_control_checkpoint()",
        "pg_walfile_name(pg_lsn)",
        "pg_current_wal_lsn()",
    ] {
        psql(&name, &format!("GRANT EXECUTE ON FUNCTION {f} TO {role}"));
    }
    let url = format!("postgres://{role}:pw@127.0.0.1:{}/{name}", infra().pg_port);
    let ts = TestServer::start_with(Options {
        db: Some((name.clone(), url)),
        ..Options::default()
    });
    let tok = ts.token("nonotify");
    let (mut a, mut b) = (device(hooks(), 1), device(hooks(), 2));
    let mut ws = try_open_ws(&ts, &tok).unwrap();
    ws_sync(&ts, &mut ws, &mut b);
    create(&mut a, "x");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert!(
        ws_push(&ts, &mut ws, &mut b, Duration::from_secs(10)),
        "no push when NOTIFY fails"
    );

    // LISTEN killed.
    let ts = TestServer::start();
    let tok = ts.token("relisten");
    let (mut a, mut b) = (device(hooks(), 1), device(hooks(), 2));
    let mut ws = try_open_ws(&ts, &tok).unwrap();
    ws_sync(&ts, &mut ws, &mut b);
    let killed = ts.psql(&format!(
        "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity WHERE datname = '{}' AND query LIKE 'LISTEN%'",
        ts.db.0
    ));
    assert_eq!(killed, "1");
    create(&mut a, "y");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert!(
        ws_push(&ts, &mut ws, &mut b, Duration::from_secs(10)),
        "no push after LISTEN was killed"
    );
    create(&mut a, "z");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert!(ws_push(&ts, &mut ws, &mut b, Duration::from_secs(10)));
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
}

/// A notification payload is at most 8000 bytes; before, the payload was
/// the account ID, so an account with a long ID got no live pushes from
/// other instances.
#[test]
fn a_long_account_id_gets_pushes_from_another_instance() {
    let one = TestServer::start();
    let two = TestServer::start_with(Options {
        db: Some(one.db.clone()),
        bucket: Some(one.bucket.clone()),
        issuer_of: Some(one.url.clone()),
        ..Options::default()
    });
    let long = "u".repeat(9000);
    let tok = one.token(&long);
    let (mut a, mut b) = (device(hooks(), 1), device(hooks(), 2));
    let mut ws = try_open_ws(&two, &tok).unwrap();
    ws_sync(&two, &mut ws, &mut b);
    create(&mut a, "x");
    sync_done(&mut a, &mut one.transport(&tok));
    assert!(
        ws_push(&two, &mut ws, &mut b, Duration::from_secs(10)),
        "no push across instances"
    );
}

// ---- two instances on one database ----

fn api(
    ts: &TestServer,
    tok: &str,
    tool: &str,
    args: serde_json::Value,
) -> (u16, serde_json::Value) {
    let r = ts
        .http
        .post(format!("{}/v1/api/tools/{tool}", ts.url))
        .bearer_auth(tok)
        .json(&args)
        .send()
        .unwrap();
    let status = r.status().as_u16();
    (status, r.json().unwrap_or_default())
}

/// The idempotency check and the undo log were guarded by a lock in each
/// process: two instances could both run a call with one key, or undo the
/// same change twice.
#[test]
fn two_instances_share_idempotency_undo_and_snapshots() {
    let one = TestServer::start();
    let two = TestServer::start_with(Options {
        db: Some(one.db.clone()),
        bucket: Some(one.bucket.clone()),
        issuer_of: Some(one.url.clone()),
        ..Options::default()
    });
    let tok = one.token("twice");
    let account = "twice";
    let events = || {
        one.psql(&format!(
            "SELECT count(*) FROM events WHERE account_id = '{account}'"
        ))
    };
    let (s, _) = api(
        &one,
        &tok,
        "create_deck",
        serde_json::json!({"id": "me/d", "title": "D", "idempotency_key": "deck"}),
    );
    assert_eq!(s, 200);
    let base: u64 = events().parse().unwrap();

    // One key, sent to both instances at once, many times.
    let mut written = 0;
    for round in 0..5 {
        let key = format!("note-{round}");
        let args = serde_json::json!({"deck": "me/d", "note": {"id": format!("n{round}"), "type": "prompt_response", "prompt": "p", "answer": "a"}, "idempotency_key": key});
        let (r1, r2) = std::thread::scope(|sc| {
            let h1 = sc.spawn(|| api(&one, &tok, "create_note", args.clone()));
            let h2 = sc.spawn(|| api(&two, &tok, "create_note", args.clone()));
            (h1.join().unwrap(), h2.join().unwrap())
        });
        assert_eq!((r1.0, r2.0), (200, 200), "{r1:?} {r2:?}");
        let replayed = [&r1.1, &r2.1]
            .iter()
            .filter(|v| v["replayed"] == serde_json::json!(true))
            .count();
        assert_eq!(replayed, 1, "round {round}: {r1:?} {r2:?}");
        let first = if r1.1["replayed"] == serde_json::json!(true) {
            &r2.1
        } else {
            &r1.1
        };
        written += first["changes"]["events"].as_u64().unwrap();
    }
    let after: u64 = events().parse().unwrap();
    assert_eq!(after - base, written, "each note written once");

    // Two undos at once on two instances undo two changes, not one twice.
    let (u1, u2) = std::thread::scope(|sc| {
        let h1 = sc.spawn(|| {
            api(
                &one,
                &tok,
                "undo",
                serde_json::json!({"idempotency_key": "u1"}),
            )
        });
        let h2 = sc.spawn(|| {
            api(
                &two,
                &tok,
                "undo",
                serde_json::json!({"idempotency_key": "u2"}),
            )
        });
        (h1.join().unwrap(), h2.join().unwrap())
    });
    assert_eq!((u1.0, u2.0), (200, 200), "{u1:?} {u2:?}");
    assert_ne!(u1.1["undo_id"], u2.1["undo_id"], "{u1:?} {u2:?}");
    assert_eq!(
        one.psql(&format!(
            "SELECT count(*) FROM undo_log WHERE account_id = '{account}' AND undone_at IS NOT NULL"
        )),
        "2"
    );
    // Snapshots: both instances at once give one current snapshot.
    let mut d = device(hooks(), 1);
    for i in 0..30 {
        create(&mut d, &format!("s{i}"));
    }
    sync_done(&mut d, &mut one.transport(&tok));
    let infos = std::thread::scope(|sc| {
        let h: Vec<_> = [&one, &two, &one, &two]
            .into_iter()
            .map(|ts| sc.spawn(|| ts.transport(&tok).snapshot_info_pub()))
            .collect();
        h.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
    });
    assert!(infos.iter().all(|i| i.hash == infos[0].hash), "{infos:?}");
    assert_eq!(
        one.psql(&format!(
            "SELECT count(*) FROM snapshots WHERE account_id = '{account}' AND replaced_at IS NULL"
        )),
        "1"
    );
    let mut fresh = device(hooks(), 9);
    sync_done(&mut fresh, &mut two.transport(&tok));
    assert_eq!(
        fresh.confirmed_digest().unwrap(),
        d.confirmed_digest().unwrap()
    );
}

/// The 7-day retention of idempotency results while calls claim keys on
/// two instances and maintenance runs at the same time. Each key starts
/// with the dead claim of an instance that died 8 days ago; maintenance
/// may delete it, or a call may take it over first. Whatever the order,
/// each key's write runs once, its result stays (it is new), and a later
/// call with the key replays it; results older than 7 days are deleted.
#[test]
fn idempotency_retention_holds_under_concurrent_claims() {
    use std::sync::atomic::{AtomicBool, Ordering};
    const DAY: i64 = 24 * 3600 * 1000;
    const KEYS: usize = 12;
    let one = TestServer::start();
    let two = TestServer::start_with(Options {
        db: Some(one.db.clone()),
        bucket: Some(one.bucket.clone()),
        issuer_of: Some(one.url.clone()),
        ..Options::default()
    });
    let tok = one.token("keys");
    let (s, r) = api(
        &one,
        &tok,
        "create_deck",
        serde_json::json!({"id": "me/k", "title": "K", "idempotency_key": "deck"}),
    );
    assert_eq!(s, 200, "{r}");
    let old = now_ms() - 8 * DAY;
    for i in 0..KEYS {
        one.psql(&format!(
            "INSERT INTO idempotency (account_id, key, tool, result, created_at) VALUES
               ('keys', 'k{i}', 'create_note', '', {old}),
               ('keys', 'old{i}', 'create_note', '{{}}', {old})"
        ));
    }
    let note = |i: usize| serde_json::json!({"deck": "me/k", "note": {"id": format!("n{i}"), "type": "prompt_response", "prompt": "p", "answer": "a"}, "idempotency_key": format!("k{i}")});
    // Maintenance runs in a loop while the calls run. A failed call must
    // not stop the loop's end, so the checks come after it.
    let done = AtomicBool::new(false);
    let results = std::thread::scope(|sc| {
        sc.spawn(|| {
            while !done.load(Ordering::SeqCst) {
                maintenance_at(&one, now_ms());
            }
        });
        let r: Vec<_> = (0..KEYS)
            .map(|i| {
                std::thread::scope(|sc| {
                    let h1 = sc.spawn(|| api(&one, &tok, "create_note", note(i)));
                    let h2 = sc.spawn(|| api(&two, &tok, "create_note", note(i)));
                    (h1.join(), h2.join())
                })
            })
            .collect();
        done.store(true, Ordering::SeqCst);
        r
    });
    for (i, (r1, r2)) in results.into_iter().enumerate() {
        let (r1, r2) = (r1.unwrap(), r2.unwrap());
        assert_eq!((r1.0, r2.0), (200, 200), "k{i}: {r1:?} {r2:?}");
        let replayed = [&r1.1, &r2.1]
            .iter()
            .filter(|v| v["replayed"] == serde_json::json!(true))
            .count();
        assert_eq!(replayed, 1, "k{i}: {r1:?} {r2:?}");
    }
    maintenance_at(&one, now_ms());
    for i in 0..KEYS {
        let (s, r) = api(&two, &tok, "create_note", note(i));
        assert_eq!(s, 200, "{r}");
        assert_eq!(r["replayed"], true, "k{i}: the result was deleted: {r}");
    }
    let (_, notes) = api(
        &one,
        &tok,
        "list_notes",
        serde_json::json!({"deck": "me/k"}),
    );
    assert_eq!(notes["total"], KEYS, "{notes}");
    assert_eq!(
        one.psql("SELECT count(*) FROM idempotency WHERE key LIKE 'old%'"),
        "0"
    );
}

// ---- two instances start at once ----

/// Two instances that start at once on a new database: the second one's
/// `CREATE TABLE IF NOT EXISTS dev_issuer_key` waited for the first one's
/// and then failed with a unique violation in `pg_type`, so the second
/// instance exited. Here the first instance's CREATE is held open in a
/// transaction until the starting server waits for it.
#[test]
fn an_instance_starts_while_another_creates_the_dev_issuer_table() {
    use sqlx_core::connection::Connection;
    let (name, url) = new_database();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut conn = rt
        .block_on(sqlx_postgres::PgConnection::connect(&url))
        .unwrap();
    let mut tx = rt.block_on(conn.begin()).unwrap();
    rt.block_on(
        sqlx_core::query::query::<sqlx_postgres::Postgres>(
            "CREATE TABLE dev_issuer_key (id int PRIMARY KEY CHECK (id = 1), pkcs8 bytea NOT NULL)",
        )
        .execute(&mut *tx),
    )
    .unwrap();
    let starting = {
        let db = (name.clone(), url.clone());
        std::thread::spawn(move || {
            TestServer::start_with(Options {
                db: Some(db),
                ..Options::default()
            })
        })
    };
    let waits = || {
        psql(
            &name,
            "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock'
               AND query LIKE 'CREATE TABLE IF NOT EXISTS dev_issuer_key%'",
        ) == "1"
    };
    assert!(
        eventually(Duration::from_secs(60), waits),
        "the server did not reach the CREATE"
    );
    rt.block_on(tx.commit()).unwrap();
    let ts = starting.join().expect("the second instance did not start");
    let tok = ts.token("both");
    let mut a = device(hooks(), 1);
    create(&mut a, "x");
    sync_done(&mut a, &mut ts.transport(&tok));
}

/// Two instances that start at once with `S3_CREATE_BUCKET=1`: both find
/// no bucket, one creates it, and the other's create answered
/// `BucketAlreadyOwnedByYou`, so that instance exited. An S3 endpoint that
/// gives exactly these two answers stands in for the race.
#[test]
fn a_bucket_created_by_another_instance_meanwhile_is_not_an_error() {
    use axum::http::{Method, StatusCode};
    use axum::response::IntoResponse;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    const OWNED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Error><Code>BucketAlreadyOwnedByYou</Code><Message>Your previous request to create the named bucket succeeded and you already own it.</Message><BucketName>race</BucketName><RequestId>1</RequestId></Error>"#;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let creates = Arc::new(AtomicUsize::new(0));
    let c = creates.clone();
    let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let c = c.clone();
        async move {
            match *req.method() {
                Method::HEAD => StatusCode::NOT_FOUND.into_response(),
                Method::PUT => {
                    c.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::CONFLICT,
                        [("content-type", "application/xml")],
                        OWNED,
                    )
                        .into_response()
                }
                _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
    });
    let l = listen();
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    rt.spawn(async move {
        let l = tokio::net::TcpListener::from_std(l).unwrap();
        axum::serve(l, app).await.unwrap();
    });
    let r = rt.block_on(async {
        let s3 = inza_server::s3::S3Store::new(
            &inza_server::config::S3Config {
                endpoint: Some(format!("http://127.0.0.1:{port}")),
                public_endpoint: None,
                bucket: "race".into(),
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                region: "us-east-1".into(),
                force_path_style: true,
                create_bucket: true,
            },
            Duration::from_secs(10),
        );
        s3.ensure_bucket().await
    });
    assert_eq!(creates.load(Ordering::SeqCst), 1);
    r.expect("a bucket that another instance created is there");
}

// ---- API writes under faults ----

/// `api` with a client that gives up after `wait`. `None`: no answer in
/// that time.
fn api_within(
    ts: &TestServer,
    tok: &str,
    tool: &str,
    args: serde_json::Value,
    wait: Duration,
) -> Option<(u16, serde_json::Value)> {
    let r = ts
        .http
        .post(format!("{}/v1/api/tools/{tool}", ts.url))
        .bearer_auth(tok)
        .timeout(wait)
        .json(&args)
        .send()
        .ok()?;
    let status = r.status().as_u16();
    Some((status, r.json().unwrap_or_default()))
}

fn note_args(deck: &str, id: &str, key: &str) -> serde_json::Value {
    serde_json::json!({"deck": deck, "note": {"id": id, "type": "prompt_response", "prompt": "p", "answer": "a"}, "idempotency_key": key})
}

/// A hung Postgres (a frozen host: connections stay open, nothing
/// answers) during an API write and a snapshot request. Before, the
/// statements of the idempotency keys, the undo log and the snapshot lock
/// had no timeout, so the request, and every later API write of the
/// account on that instance (they wait for its write lock), hung for ever.
#[test]
fn postgres_hang_during_api_write_and_snapshot() {
    let proxy = Proxy::start(infra().pg_port.parse().unwrap());
    let (name, _) = new_database();
    let ts = TestServer::start_with(Options {
        db: Some((name.clone(), proxy.pg_url(&name))),
        timeouts: short_timeouts(),
        ..Options::default()
    });
    let tok = ts.token("apihang");
    let (s, r) = api(
        &ts,
        &tok,
        "create_deck",
        serde_json::json!({"id": "me/h", "title": "H", "idempotency_key": "deck"}),
    );
    assert_eq!(s, 200, "{r}");
    proxy.pause(true);
    let t = Instant::now();
    let r = api_within(
        &ts,
        &tok,
        "create_note",
        note_args("me/h", "n1", "k1"),
        CLIENT_WAIT,
    );
    let took = t.elapsed();
    let snap = ts
        .http
        .get(format!("{}/v1/snapshot", ts.url))
        .bearer_auth(&tok)
        .timeout(CLIENT_WAIT)
        .send()
        .map(|r| r.status().as_u16());
    let snap_took = t.elapsed() - took;
    proxy.pause(false);
    let (s, body) = r.expect("no answer while Postgres hangs");
    assert!(s >= 500, "{s} {body}");
    assert!(took < CLOSED_WITHIN, "the write took {took:?}");
    assert!(snap.as_ref().is_ok_and(|s| *s >= 500), "{snap:?}");
    assert!(snap_took < CLOSED_WITHIN, "the snapshot took {snap_took:?}");
    // Back: the same key writes the note once.
    let mut last = None;
    assert!(
        eventually(Duration::from_secs(60), || {
            last = api_within(
                &ts,
                &tok,
                "create_note",
                note_args("me/h", "n1", "k1"),
                CLIENT_WAIT,
            );
            last.as_ref().is_some_and(|(s, _)| *s == 200)
        }),
        "{last:?}"
    );
    let (_, notes) = api(&ts, &tok, "list_notes", serde_json::json!({"deck": "me/h"}));
    assert_eq!(notes["total"], 1, "{notes}");
}

/// A connection that holds the account row lock of `account` (the lock
/// that every write of the account takes, §8.3 step 2): the account's
/// writes wait until [`release`] ends the transaction.
fn hold_account_lock(
    rt: &tokio::runtime::Runtime,
    url: &str,
    account: &str,
) -> sqlx_postgres::PgConnection {
    use sqlx_core::connection::Connection;
    let mut c = rt
        .block_on(sqlx_postgres::PgConnection::connect(url))
        .unwrap();
    for sql in [
        "BEGIN",
        "SELECT 1 FROM accounts WHERE account_id = $1 FOR UPDATE",
    ] {
        rt.block_on(
            sqlx_core::query::query::<sqlx_postgres::Postgres>(sql)
                .bind(account)
                .execute(&mut c),
        )
        .unwrap();
    }
    c
}

fn release(rt: &tokio::runtime::Runtime, mut c: sqlx_postgres::PgConnection) {
    rt.block_on(sqlx_core::query::query::<sqlx_postgres::Postgres>("COMMIT").execute(&mut c))
        .unwrap();
}

/// Whether a statement of the database waits for a lock.
fn lock_waiter(db: &str) -> bool {
    psql(
        db,
        "SELECT count(*) FROM pg_stat_activity
          WHERE datname = current_database() AND wait_event_type = 'Lock'",
    ) != "0"
}

/// A write that takes longer than the stale time of an idempotency claim
/// (a large import, a slow database). Before, another instance took the
/// claim over after that time and ran the write a second time while the
/// first still ran; and the first then stored its result over the new
/// claim. Now the first call renews its claim while it runs, and stores
/// its result only while it still owns the claim. The write is held at
/// the account lock for three times the stale time.
#[test]
fn a_long_write_keeps_its_idempotency_claim() {
    let timeouts = inza_server::config::Timeouts {
        idempotency_claim: Duration::from_secs(2),
        ..Default::default()
    };
    let one = TestServer::start_with(Options {
        timeouts,
        ..Options::default()
    });
    let two = TestServer::start_with(Options {
        db: Some(one.db.clone()),
        bucket: Some(one.bucket.clone()),
        issuer_of: Some(one.url.clone()),
        timeouts,
        ..Options::default()
    });
    let tok = one.token("long");
    let (s, r) = api(
        &one,
        &tok,
        "create_deck",
        serde_json::json!({"id": "me/l", "title": "L", "idempotency_key": "deck"}),
    );
    assert_eq!(s, 200, "{r}");
    let events = || -> u64 {
        one.psql("SELECT count(*) FROM events WHERE account_id = 'long'")
            .parse()
            .unwrap()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();

    // The second instance comes after the stale time: it waits for the
    // first call's result instead of running the write again.
    let base = events();
    let lock = hold_account_lock(&rt, &one.db.1, "long");
    let (r1, r2) = std::thread::scope(|sc| {
        let h1 = sc.spawn(|| {
            api_within(
                &one,
                &tok,
                "create_note",
                note_args("me/l", "n1", "k1"),
                CLIENT_WAIT,
            )
        });
        assert!(eventually(Duration::from_secs(30), || lock_waiter(
            &one.db.0
        )));
        std::thread::sleep(3 * timeouts.idempotency_claim);
        let h2 = sc.spawn(|| {
            api_within(
                &two,
                &tok,
                "create_note",
                note_args("me/l", "n1", "k1"),
                CLIENT_WAIT,
            )
        });
        std::thread::sleep(timeouts.idempotency_claim);
        release(&rt, lock);
        (h1.join().unwrap(), h2.join().unwrap())
    });
    let (r1, r2) = (r1.expect("first call"), r2.expect("second call"));
    assert_eq!((r1.0, r2.0), (200, 200), "{r1:?} {r2:?}");
    assert_eq!(r1.1["replayed"], serde_json::Value::Null, "{r1:?}");
    assert_eq!(r2.1["replayed"], true, "{r2:?}");
    assert_eq!(events() - base, r1.1["changes"]["events"].as_u64().unwrap());

    // A claim taken over while the first write runs (its instance seemed
    // dead): the first call does not store its result over the new claim,
    // and does not write either (else the new owner writes it again).
    let base = events();
    let lock = hold_account_lock(&rt, &one.db.1, "long");
    let r = std::thread::scope(|sc| {
        let h = sc.spawn(|| {
            api_within(
                &one,
                &tok,
                "create_note",
                note_args("me/l", "n2", "k2"),
                CLIENT_WAIT,
            )
        });
        assert!(eventually(Duration::from_secs(30), || lock_waiter(
            &one.db.0
        )));
        one.psql(&format!(
            "UPDATE idempotency SET owner = 'other', created_at = {} WHERE account_id = 'long' AND key = 'k2'",
            now_ms()
        ));
        release(&rt, lock);
        h.join().unwrap()
    });
    let (s, r) = r.expect("call");
    assert_eq!((s, &r["kind"]), (409, &serde_json::json!("retry")), "{r}");
    assert_eq!(events(), base);
    assert_eq!(
        one.psql("SELECT owner || ':' || result FROM idempotency WHERE account_id = 'long' AND key = 'k2'"),
        "other:"
    );
}

/// A client that goes away during a keyed write (a timeout, a lost
/// network). Before, the handler was dropped: the events were committed
/// anyway, but the undo entry and the result were not stored, and the
/// key's claim stayed, so the client's retry waited the full stale time
/// (5 minutes) and then ran the write a second time. Now the call ends in
/// its own task, and the retry gets the stored result.
#[test]
fn a_client_that_goes_away_during_a_keyed_write_gets_the_result_on_retry() {
    let ts = TestServer::start();
    let tok = ts.token("gone");
    let (s, r) = api(
        &ts,
        &tok,
        "create_deck",
        serde_json::json!({"id": "me/g", "title": "G", "idempotency_key": "deck"}),
    );
    assert_eq!(s, 200, "{r}");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let lock = hold_account_lock(&rt, &ts.db.1, "gone");
    let first = std::thread::scope(|sc| {
        let h = sc.spawn(|| {
            api_within(
                &ts,
                &tok,
                "create_note",
                note_args("me/g", "n1", "k1"),
                Duration::from_secs(5),
            )
        });
        assert!(eventually(Duration::from_secs(30), || lock_waiter(
            &ts.db.0
        )));
        h.join().unwrap()
    });
    assert!(first.is_none(), "{first:?}");
    release(&rt, lock);
    let (s, r) = api_within(
        &ts,
        &tok,
        "create_note",
        note_args("me/g", "n1", "k1"),
        Duration::from_secs(60),
    )
    .expect("no answer to the retry");
    assert_eq!(s, 200, "{r}");
    assert_eq!(r["replayed"], true, "{r}");
    let (_, notes) = api(&ts, &tok, "list_notes", serde_json::json!({"deck": "me/g"}));
    assert_eq!(notes["total"], 1, "{notes}");
    assert_eq!(
        ts.psql("SELECT count(*) FROM undo_log WHERE account_id = 'gone' AND tool = 'create_note'"),
        "1"
    );
}

/// A crash after the events of a keyed write, before the rows that belong
/// to them. Before, the events committed in a transaction of their own,
/// and the undo entry and the idempotency result each in a statement after
/// it: a crash between the steps left events without their result, and the
/// retry with the key wrote them again. A crash during an undo left its
/// entry marked undone with nothing undone, so the next undo took back an
/// older change. Here a trigger fails the step after the events, as a
/// crash stops the process there: nothing after it runs, so a claim is not
/// given back either.
#[test]
fn a_crash_after_the_events_of_a_keyed_write_never_writes_them_twice() {
    let ts = TestServer::start_with(Options {
        timeouts: inza_server::config::Timeouts {
            idempotency_claim: Duration::from_secs(2),
            ..Default::default()
        },
        ..Options::default()
    });
    let tok = ts.token("crash");
    let (s, r) = api(
        &ts,
        &tok,
        "create_deck",
        serde_json::json!({"id": "me/c", "title": "C", "idempotency_key": "deck"}),
    );
    assert_eq!(s, 200, "{r}");
    let count = |sql: &str| -> u64 { ts.psql(sql).parse().unwrap() };
    let events = || count("SELECT count(*) FROM events WHERE account_id = 'crash'");
    let notes = || {
        let (_, n) = api(&ts, &tok, "list_notes", serde_json::json!({"deck": "me/c"}));
        n["total"].as_u64().unwrap()
    };
    ts.psql(
        "CREATE FUNCTION crash() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'crash'; END $$",
    );
    // The undo entry, then the result.
    let steps = [
        "BEFORE INSERT ON undo_log FOR EACH ROW",
        "BEFORE UPDATE ON idempotency FOR EACH ROW WHEN (NEW.result <> '')",
    ];
    for (i, step) in steps.iter().enumerate() {
        let base = events();
        let args = note_args("me/c", &format!("n{i}"), &format!("k{i}"));
        ts.psql(&format!(
            "CREATE TRIGGER crash {step} EXECUTE FUNCTION crash()"
        ));
        let first = api_within(&ts, &tok, "create_note", args.clone(), CLIENT_WAIT);
        ts.psql(&format!(
            "DROP TRIGGER crash ON {}",
            step.split(' ').nth(3).unwrap()
        ));
        let (s, r) = api_within(&ts, &tok, "create_note", args, CLIENT_WAIT).expect("retry");
        assert_eq!(s, 200, "step {step}: first {first:?}, retry {r}");
        assert_eq!(notes(), i as u64 + 1, "step {step}");
        assert_eq!(
            events() - base,
            r["changes"]["events"].as_u64().unwrap(),
            "step {step}: the note's events were written twice"
        );
        assert_eq!(
            count(
                "SELECT count(*) FROM undo_log WHERE account_id = 'crash' AND tool = 'create_note'"
            ),
            i as u64 + 1,
            "step {step}"
        );
    }

    // An undo whose events fail: its entry stays to undo.
    let newest = count("SELECT max(id) FROM undo_log WHERE account_id = 'crash'");
    ts.psql(
        "CREATE TRIGGER crash BEFORE INSERT ON events FOR EACH STATEMENT EXECUTE FUNCTION crash()",
    );
    ts.psql(
        "CREATE TRIGGER give_back BEFORE UPDATE ON undo_log FOR EACH ROW WHEN (NEW.undone_at IS NULL) EXECUTE FUNCTION crash()",
    );
    let first = api_within(
        &ts,
        &tok,
        "undo",
        serde_json::json!({"idempotency_key": "u1"}),
        CLIENT_WAIT,
    );
    assert!(first.as_ref().is_none_or(|(s, _)| *s >= 500), "{first:?}");
    ts.psql("DROP TRIGGER crash ON events");
    ts.psql("DROP TRIGGER give_back ON undo_log");
    let (s, r) = api(
        &ts,
        &tok,
        "undo",
        serde_json::json!({"idempotency_key": "u2"}),
    );
    assert_eq!(s, 200, "{r}");
    assert_eq!(
        r["undo_id"], newest,
        "the undo took back an older change: {r}"
    );
    assert_eq!(notes(), 1);
    assert_eq!(
        count("SELECT count(*) FROM undo_log WHERE account_id = 'crash' AND undone_at IS NOT NULL"),
        1
    );
}

/// Large API bodies (packages with media) at once. Handling one costs
/// several times its size (a 64 MiB body, about 450 MiB), and nothing
/// bounded how many ran at once: a few clients could take all the
/// server's memory. Now they share a budget; one over it waits, and small
/// requests never wait. Here the budget takes one 1.5 MiB package, and the
/// first one is held at its account's lock.
#[test]
fn large_api_bodies_wait_for_the_memory_budget() {
    use base64::Engine;
    let ts = TestServer::start_with(Options {
        large_body_budget: 2 * 1024 * 1024,
        ..Options::default()
    });
    let package = |deck: &str, seed: u32| {
        let audio: Vec<u8> = (0..1536 * 1024u32)
            .map(|i| (i.wrapping_mul(2654435761).wrapping_add(seed) >> 13) as u8)
            .collect();
        serde_json::json!({"files": {
            "deck.yaml": format!("format: open-deck\nid: {deck}\ntitle: Big\n"),
            "notes/a.yaml": "notes:\n  - id: talk\n    type: prompt_response\n    prompt:\n      - html: Listen\n        media:\n          - {kind: audio, src: assets/audio/a.mp3}\n    answer: A\n",
            "assets/audio/a.mp3": {"base64": base64::engine::general_purpose::STANDARD.encode(&audio)},
        }, "idempotency_key": "pkg"})
    };
    let (ta, tb) = (ts.token("held"), ts.token("other"));
    let (s, r) = api(
        &ts,
        &ta,
        "create_deck",
        serde_json::json!({"id": "me/first", "title": "F", "idempotency_key": "deck"}),
    );
    assert_eq!(s, 200, "{r}");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let lock = hold_account_lock(&rt, &ts.db.1, "held");
    std::thread::scope(|sc| {
        let held =
            sc.spawn(|| api_within(&ts, &ta, "import_package", package("me/a", 1), CLIENT_WAIT));
        assert!(eventually(Duration::from_secs(30), || lock_waiter(
            &ts.db.0
        )));
        // Another account's small call does not wait.
        let small = api_within(
            &ts,
            &tb,
            "create_deck",
            serde_json::json!({"id": "me/s", "title": "S", "idempotency_key": "s"}),
            Duration::from_secs(20),
        );
        assert_eq!(small.map(|r| r.0), Some(200));
        // Another account's large call waits for the budget.
        let waited = api_within(
            &ts,
            &tb,
            "import_package",
            package("me/b", 2),
            Duration::from_secs(8),
        );
        assert!(waited.is_none(), "ran next to the held one: {waited:?}");
        // So does one sent without a length (chunked): before, it passed
        // the budget, which only read `Content-Length`.
        let mut body = package("me/c", 3);
        body["idempotency_key"] = "chunked".into();
        let body = serde_json::to_vec(&body).unwrap();
        let chunked = ts
            .http
            .post(format!("{}/v1/api/tools/import_package", ts.url))
            .bearer_auth(&tb)
            .header("content-type", "application/json")
            .timeout(Duration::from_secs(8))
            .body(reqwest::blocking::Body::new(std::io::Cursor::new(body)))
            .send();
        assert!(chunked.is_err(), "ran next to the held one: {chunked:?}");
        release(&rt, lock);
        let (s, r) = held.join().unwrap().expect("the held call");
        assert_eq!(s, 200, "{r}");
    });
    let (s, r) = api_within(&ts, &tb, "import_package", package("me/b", 2), CLIENT_WAIT)
        .expect("after the budget is free");
    assert_eq!(s, 200, "{r}");
}

/// A ZIP package (`zip_base64`) unpacked up to 1 GiB in memory, the deck
/// format's limit, from a body of a few KiB: the large body budget counts
/// the body, not what it unpacks to, so a few such calls could take all
/// the server's memory. Now a package may unpack to at most the budget,
/// and it holds its unpacked size of the budget while it imports.
#[test]
fn a_small_zip_that_unpacks_past_the_budget_is_refused() {
    use base64::Engine;
    let ts = TestServer::start_with(Options {
        large_body_budget: 2 * 1024 * 1024,
        ..Options::default()
    });
    let zip = |asset: Vec<u8>| {
        let mut files = inza_core::deck::Files::new();
        files.insert(
            "deck.yaml".into(),
            b"format: open-deck\nid: me/z\ntitle: Z\n".to_vec(),
        );
        files.insert(
            "notes/a.yaml".into(),
            b"notes:\n  - id: talk\n    type: prompt_response\n    prompt:\n      - html: Listen\n        media:\n          - {kind: audio, src: assets/audio/a.mp3}\n    answer: A\n".to_vec(),
        );
        files.insert("assets/audio/a.mp3".into(), asset);
        base64::engine::general_purpose::STANDARD.encode(inza_core::deck::files_to_zip(&files))
    };
    let tok = ts.token("bomb");
    let bomb = zip(vec![0u8; 3 * 1024 * 1024]);
    assert!(bomb.len() < 64 * 1024, "{}", bomb.len());
    let (s, r) = api(
        &ts,
        &tok,
        "import_package",
        serde_json::json!({"zip_base64": bomb, "idempotency_key": "z1"}),
    );
    assert_eq!(s, 413, "{r}");
    assert!(r["message"].as_str().unwrap().contains("2 MiB"), "{r}");
    // Within the budget, a ZIP still imports.
    let (s, r) = api(
        &ts,
        &tok,
        "import_package",
        serde_json::json!({"zip_base64": zip(vec![1u8; 512 * 1024]), "idempotency_key": "z2"}),
    );
    assert_eq!(s, 200, "{r}");
}

/// An idempotency key too long for the key's index entry made the call
/// fail with HTTP 500 after the claim insert. Now a key over 255 bytes is
/// an argument error, and nothing runs.
#[test]
fn a_long_idempotency_key_is_an_argument_error() {
    let ts = TestServer::start();
    let tok = ts.token("long-key");
    let key: String = (0..2000u32)
        .map(|i| char::from_u32(0x4e00 + i.wrapping_mul(7919) % 20000).unwrap())
        .collect();
    let (s, r) = api(
        &ts,
        &tok,
        "create_deck",
        serde_json::json!({"id": "me/k", "title": "K", "idempotency_key": key}),
    );
    assert_eq!(s, 422, "{r}");
    assert_eq!(r["kind"], "invalid", "{r}");
    let r = ts
        .http
        .post(format!("{}/v1/api/ops/decks", ts.url))
        .bearer_auth(&tok)
        .header("idempotency-key", "k".repeat(256))
        .json(&serde_json::json!({}))
        .send()
        .unwrap();
    assert_eq!(r.status().as_u16(), 422);
    assert_eq!(
        ts.psql("SELECT count(*) FROM events WHERE account_id = 'long-key'"),
        "0"
    );
}
