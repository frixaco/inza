//! End-to-end tests over HTTP against Postgres 17 and MinIO in Docker.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use futures_util::SinkExt;
use inza_core::core_hooks as hooks;
use inza_core::schema::CARD as CARD_TYPE;
use inza_server::push::{PushFuture, PushMessage, PushSender};
use inza_sync::cbor::{self, MapR, MapW, as_array};
use inza_sync::device::{Device, Next, Transport};
use inza_sync::event::Body;
use inza_sync::media::{
    CommitRequest, CommitResponse, CommitResult, MissingItem, MissingRequest, MissingResponse,
    UploadPlan,
};
use inza_sync::protocol::{Message, SyncOk, SyncRequest, SyncResponse};
use inza_sync::types::{RecordKey, blake3_hash, hex, sha256};
use inza_sync::wire::{self, CONTENT_TYPE_CBOR, CONTENT_TYPE_CBOR_ZSTD};
use tokio_tungstenite::tungstenite::Message as Ws;

/// These tests exercise the sync protocol with generic records. Decks
/// (`inza_core::schema::DECK`) have two free text fields, title (1) and
/// description (2), so the protocol is tested without building
/// deck-format notes.
const NOTE: u16 = inza_core::schema::DECK;

fn text(s: &str) -> Vec<u8> {
    cbor::enc(ciborium::value::Value::Text(s.into()))
}

fn create(d: &mut Device, id: &str, v: &str) {
    d.commit(
        vec![Body::RecordCreate {
            key: RecordKey::new(NOTE, id),
            fields: vec![(1, text(v)), (2, text("back"))],
            tags: vec!["t".into()],
        }],
        false,
    )
    .unwrap();
}

fn edit(d: &mut Device, id: &str, f: u32, v: &str) {
    let b = d
        .edit_body(&RecordKey::new(NOTE, id), vec![(f, text(v))])
        .unwrap();
    d.commit(vec![b], false).unwrap();
}

#[test]
fn sync_two_devices_with_conflict_and_review() {
    let ts = TestServer::start();
    let tok = ts.token("alice");
    let (mut a, mut b) = (device(hooks(), 1), device(hooks(), 2));
    let (mut ta, mut tb) = (ts.transport(&tok), ts.transport(&tok));
    create(&mut a, "n1", "front");
    a.commit(
        vec![Body::RecordCreate {
            key: RecordKey::new(CARD_TYPE, "d:n1:"),
            fields: vec![(1, text("d")), (2, text("n1"))],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
    a.commit(
        vec![Body::Review {
            card: "d:n1:".into(),
            grade: 3,
            duration_ms: 1200,
            state_before: vec![],
            state_after: vec![1, 2, 3],
        }],
        false,
    )
    .unwrap();
    sync_done(&mut a, &mut ta);
    sync_done(&mut b, &mut tb);
    assert_eq!(
        b.record(&RecordKey::new(NOTE, "n1"))
            .unwrap()
            .unwrap()
            .value(1),
        Some(&text("front")[..])
    );
    assert!(b.card_state(&"d:n1:".into()).unwrap().unwrap().answered);

    // Same field on both devices: the first push wins, the other is a conflict.
    edit(&mut a, "n1", 1, "A");
    edit(&mut b, "n1", 1, "B");
    sync_done(&mut a, &mut ta);
    sync_done(&mut b, &mut tb);
    sync_done(&mut a, &mut ta);
    for d in [&a, &b] {
        assert_eq!(
            d.record(&RecordKey::new(NOTE, "n1"))
                .unwrap()
                .unwrap()
                .value(1),
            Some(&text("A")[..])
        );
        assert_eq!(d.conflicts(true).unwrap().len(), 1);
    }
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
    assert_eq!(a.check_local_view().unwrap(), None);
}

#[test]
fn raw_cbor_bodies() {
    let ts = TestServer::start();
    let tok = ts.token("raw");
    let mut a = device(hooks(), 3);
    for i in 0..5 {
        create(
            &mut a,
            &format!("n{i}"),
            "some longer text so the request body is compressed",
        );
    }
    let req = a.build_request().unwrap();
    let post = |ct: &str, body: Vec<u8>| {
        ts.http
            .post(format!("{}/v1/sync", ts.url))
            .bearer_auth(&tok)
            .header("content-type", ct)
            .body(body)
            .send()
            .unwrap()
    };
    // Uncompressed CBOR in, zstd CBOR out (the response has the events).
    let r = post(CONTENT_TYPE_CBOR, req.to_cbor());
    assert_eq!(r.status(), 200);
    let ct = r.headers()["content-type"].to_str().unwrap().to_string();
    assert_eq!(ct, CONTENT_TYPE_CBOR_ZSTD);
    let resp: SyncResponse = wire::decode(&ct, &r.bytes().unwrap()).unwrap();
    let SyncResponse::Ok(ok) = &resp else {
        panic!("{resp:?}")
    };
    assert_eq!(ok.results.len(), 5);
    assert_eq!(ok.head, 5);
    // The same request again, zstd-compressed: the same results (§8.2 retry).
    let z = wire::encode(&req);
    assert_eq!(z.content_type, CONTENT_TYPE_CBOR_ZSTD);
    let r2 = post(z.content_type, z.bytes);
    let ct = r2.headers()["content-type"].to_str().unwrap().to_string();
    let SyncResponse::Ok(ok2) = wire::decode::<SyncResponse>(&ct, &r2.bytes().unwrap()).unwrap()
    else {
        panic!()
    };
    assert_eq!(ok2.results, ok.results);
    assert_eq!(ok2.head, 5);
    a.handle_response(resp).unwrap();

    // Errors.
    assert_eq!(post("application/json", req.to_cbor()).status(), 415);
    assert_eq!(
        post(CONTENT_TYPE_CBOR, b"\xff\x00garbage".to_vec()).status(),
        400
    );
    let bad = SyncRequest {
        protocol: 99,
        ..req.clone()
    };
    assert_eq!(post(CONTENT_TYPE_CBOR, bad.to_cbor()).status(), 400);
    // Small responses are not compressed (§12: under 256 bytes).
    let empty = a.build_request().unwrap();
    let r = post(CONTENT_TYPE_CBOR, empty.to_cbor());
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], CONTENT_TYPE_CBOR);
    let bytes = r.bytes().unwrap();
    assert!(bytes.len() < 256, "{} bytes", bytes.len());
    let SyncResponse::Ok(ok) = SyncResponse::from_cbor(&bytes).unwrap() else {
        panic!()
    };
    assert_eq!((ok.head, ok.events.len()), (5, 0));
}

#[test]
fn auth_rejections_and_metadata() {
    let ts = TestServer::start();
    let get = |tok: Option<&str>| {
        let mut r = ts.http.get(format!("{}/v1/sync/buckets", ts.url));
        if let Some(t) = tok {
            r = r.bearer_auth(t);
        }
        r.send().unwrap()
    };
    let prm = format!("{}/.well-known/oauth-protected-resource", ts.url);
    let r = get(None);
    assert_eq!(r.status(), 401);
    let www = r.headers()["www-authenticate"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        www.starts_with("Bearer ") && www.contains(&format!("resource_metadata=\"{prm}\"")),
        "{www}"
    );
    // The scopes to request (MCP authorization spec, Scope Selection).
    assert!(www.contains(", scope=\"sync\""), "{www}");

    // Garbage, expired, unsigned and HMAC tokens: on every route, in
    // `every_account_route_needs_a_valid_token`. Wrong audience:
    assert_eq!(
        get(Some(&ts.token_json(
            serde_json::json!({"sub": "x", "aud": "https://other.example"})
        )))
        .status(),
        401
    );
    // Signed by another key with the same issuer.
    let other =
        inza_server::dev_issuer::DevIssuer::new(format!("{}/dev-issuer", ts.url), ts.url.clone());
    assert_eq!(get(Some(&other.mint("x", 600, None, None))).status(), 401);
    // Valid.
    assert_eq!(get(Some(&ts.token("x"))).status(), 200);
    // A token in the query string is accepted only by the WebSocket
    // (browsers cannot set its headers); it would end up in access logs.
    let r = ts
        .http
        .get(format!(
            "{}/v1/sync/buckets?access_token={}",
            ts.url,
            ts.token("x")
        ))
        .send()
        .unwrap();
    assert_eq!(r.status(), 401);
    // The WebSocket checks the token when it opens.
    let ws = ts.url.replace("http://", "ws://") + "/v1/sync/live";
    let r = ts.rt.block_on(tokio_tungstenite::connect_async(ws.clone()));
    match r {
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => assert_eq!(resp.status(), 401),
        other => panic!("{other:?}"),
    }

    // Protected resource metadata (RFC 9728).
    let m: serde_json::Value = ts.http.get(&prm).send().unwrap().json().unwrap();
    assert_eq!(m["resource"], ts.url.as_str());
    assert_eq!(
        m["authorization_servers"][0],
        format!("{}/dev-issuer", ts.url).as_str()
    );
    assert_eq!(m["scopes_supported"][0], "sync");
    let m: serde_json::Value = ts
        .http
        .get(format!("{prm}/mcp"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(m["resource"], format!("{}/mcp", ts.url).as_str());
}

#[test]
fn rate_limit() {
    let ts = TestServer::start_with(Options {
        // Slow refill: a token takes 50 s, so slow requests cannot refill one.
        rate: (0.02, 2.0),
        ..Options::default()
    });
    let tok = ts.token("busy");
    let mut a = device(hooks(), 6);
    let req = a.build_request().unwrap();
    let mut statuses = Vec::new();
    for _ in 0..3 {
        let r = ts
            .http
            .post(format!("{}/v1/sync", ts.url))
            .bearer_auth(&tok)
            .header("content-type", CONTENT_TYPE_CBOR)
            .body(req.to_cbor())
            .send()
            .unwrap();
        statuses.push((
            r.status().as_u16(),
            r.headers()
                .get("retry-after")
                .map(|v| v.to_str().unwrap().to_string()),
        ));
    }
    assert_eq!(statuses[0].0, 200);
    assert_eq!(statuses[1].0, 200);
    assert_eq!(statuses[2].0, 429);
    assert!(statuses[2].1.as_deref().unwrap().parse::<u64>().unwrap() >= 1);
    // The live socket has the same limit: the request fails and the socket
    // closes with 1011, so the client falls back to POST and backs off.
    let mut ws = open_ws(&ts, &tok);
    ts.rt
        .block_on(ws.send(Ws::Binary(wire::encode(&req).bytes.into())))
        .unwrap();
    assert_eq!(close_code(&ts, &mut ws), 1011);
    // The API and MCP share the account's bucket (before, they had none).
    for path in ["/v1/api/tools/list_decks", "/v1/api/ops/decks"] {
        let r = ts
            .http
            .post(format!("{}{path}", ts.url))
            .bearer_auth(&tok)
            .json(&serde_json::json!({}))
            .send()
            .unwrap();
        assert_eq!(r.status().as_u16(), 429, "{path}");
        assert!(r.headers().contains_key("retry-after"), "{path}");
        let v: serde_json::Value = r.json().unwrap();
        assert_eq!(v["kind"], "rate_limited", "{path}: {v}");
    }
    // So do the media, snapshot, bucket, repair and push routes (before,
    // they had no limit: `media/missing` alone creates up to 10 000
    // staging uploads per call).
    let hash = "00".repeat(32);
    for (method, path) in [
        ("POST", "/v1/media/missing".to_string()),
        ("POST", "/v1/media/commit".to_string()),
        ("POST", "/v1/media/urls".to_string()),
        ("GET", format!("/v1/media/{hash}")),
        ("GET", "/v1/snapshot".to_string()),
        ("GET", "/v1/sync/buckets".to_string()),
        ("POST", "/v1/sync/buckets".to_string()),
        ("POST", "/v1/sync/repair".to_string()),
        ("POST", "/v1/push/register".to_string()),
    ] {
        let url = format!("{}{path}", ts.url);
        let r = match method {
            "GET" => ts.http.get(url),
            _ => ts.http.post(url).header("content-type", CONTENT_TYPE_CBOR),
        }
        .bearer_auth(&tok)
        .send()
        .unwrap();
        assert_eq!(r.status().as_u16(), 429, "{path}");
        assert!(r.headers().contains_key("retry-after"), "{path}");
    }
    // Accounts have their own buckets.
    let other = ts.token("calm");
    assert!(matches!(
        ts.call::<_, SyncResponse>(&other, "/v1/sync", &req),
        Ok(SyncResponse::Ok(_))
    ));
}

#[test]
fn websocket_live_push_between_two_devices() {
    let ts = TestServer::start();
    let tok = ts.token("live");
    let mut a = device(hooks(), 7);
    let mut b = device(hooks(), 8);
    let mut ta = ts.transport(&tok);
    let mut ws = open_ws(&ts, &tok);

    // B's first request over the socket.
    ws_sync(&ts, &mut ws, &mut b);

    // A changes something over POST; B gets it pushed. (The latency of the
    // push, §1 goal 4, is a number of the load test: a bound here fails on
    // a busy machine.)
    create(&mut a, "pushed", "hello");
    sync_done(&mut a, &mut ta);
    let ok = SyncOk::from_cbor(&next_binary(&ts, &mut ws)).unwrap();
    assert_eq!(b.handle_live(ok).unwrap(), Next::Done);
    assert_eq!(
        b.record(&RecordKey::new(NOTE, "pushed"))
            .unwrap()
            .unwrap()
            .value(1),
        Some(&text("hello")[..])
    );

    // B pushes over the socket; A's POST then pulls it; B's socket does not
    // echo B's own change back as a push.
    edit(&mut b, "pushed", 1, "from b");
    ws_sync(&ts, &mut ws, &mut b);
    sync_done(&mut a, &mut ta);
    assert_eq!(
        a.record(&RecordKey::new(NOTE, "pushed"))
            .unwrap()
            .unwrap()
            .value(1),
        Some(&text("from b")[..])
    );
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
    assert_quiet(&ts, &mut ws, "B's own change echoed back");

    // Token expiry closes the socket with 4001 (§8.1). The token is in the
    // query string, as browsers send it.
    let short = ts.token_json(serde_json::json!({"sub": "live", "ttl_s": 3}));
    let (mut ws2, _) = ts
        .rt
        .block_on(tokio_tungstenite::connect_async(
            ts.url.replace("http://", "ws://") + "/v1/sync/live?access_token=" + &short,
        ))
        .unwrap();
    assert_eq!(close_code(&ts, &mut ws2), 4001);
}

#[test]
fn concurrent_devices_get_a_strict_seq_order() {
    let ts = TestServer::start();
    let tok = ts.token("many");
    let mut handles = Vec::new();
    for i in 0..4u64 {
        let mut t = ts.transport(&tok);
        handles.push(std::thread::spawn(move || {
            let mut d = device(hooks(), 100 + i);
            for round in 0..5 {
                for k in 0..6 {
                    create(&mut d, &format!("d{i}-r{round}-k{k}"), "x");
                }
                sync_done(&mut d, &mut t);
            }
            d
        }));
    }
    let mut devs: Vec<Device> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let mut t = ts.transport(&tok);
    for d in devs.iter_mut() {
        sync_done(d, &mut t);
    }
    let digest = devs[0].confirmed_digest().unwrap();
    for d in &devs {
        assert_eq!(d.confirmed_digest().unwrap(), digest);
    }
    assert_eq!(
        ts.psql("SELECT count(*), min(seq), max(seq) FROM events WHERE account_id = 'many'"),
        "120|1|120"
    );
}

// ---- media ----

struct UrlsRequest(Vec<[u8; 32]>);
struct UrlsResponse(Vec<([u8; 32], Option<String>)>);

impl Message for UrlsRequest {
    fn to_value(&self) -> ciborium::value::Value {
        MapW::new()
            .v(
                0,
                ciborium::value::Value::Array(
                    self.0
                        .iter()
                        .map(|h| ciborium::value::Value::Bytes(h.to_vec()))
                        .collect(),
                ),
            )
            .build()
    }
    fn from_value(_: ciborium::value::Value) -> inza_sync::Result<Self> {
        unimplemented!()
    }
}

impl Message for UrlsResponse {
    fn to_value(&self) -> ciborium::value::Value {
        unimplemented!()
    }
    fn from_value(v: ciborium::value::Value) -> inza_sync::Result<Self> {
        let mut m = MapR::new(v)?;
        let mut out = Vec::new();
        for i in as_array(m.req(0)?)? {
            let mut a = as_array(i)?.into_iter();
            let h = cbor::as_hash(a.next().unwrap())?;
            out.push((
                h,
                match a.next() {
                    Some(ciborium::value::Value::Text(t)) => Some(t),
                    _ => None,
                },
            ));
        }
        Ok(UrlsResponse(out))
    }
}

#[test]
fn media_upload_commit_download_against_minio() {
    let ts = TestServer::start();
    let tok = ts.token("media");
    let data = b"an image, honestly".repeat(100);
    let sha = sha256(&data);

    let r: MissingResponse = ts
        .call(
            &tok,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![(sha, data.len() as u64)],
            },
        )
        .unwrap();
    let MissingItem::Upload {
        staging_key,
        plan: UploadPlan::Single { url },
    } = &r.items[0].1
    else {
        panic!("{r:?}")
    };
    assert!(staging_key.starts_with("uploads/media/"), "{staging_key}");
    assert!(url.contains("X-Amz-Signature"), "{url}");
    let put = ts.http.put(url).body(data.clone()).send().unwrap();
    assert!(
        put.status().is_success(),
        "{}: {}",
        put.status(),
        put.text().unwrap()
    );

    let c: CommitResponse = ts
        .call(
            &tok,
            "/v1/media/commit",
            &CommitRequest {
                staging_keys: vec![staging_key.clone()],
            },
        )
        .unwrap();
    assert_eq!(c.results, vec![(staging_key.clone(), CommitResult::Stored)]);
    // A retried commit: the staged object is gone.
    let c: CommitResponse = ts
        .call(
            &tok,
            "/v1/media/commit",
            &CommitRequest {
                staging_keys: vec![staging_key.clone()],
            },
        )
        .unwrap();
    assert_eq!(c.results[0].1, CommitResult::Missing);
    // The same account asks again: present, nothing to upload.
    let r: MissingResponse = ts
        .call(
            &tok,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![(sha, data.len() as u64)],
            },
        )
        .unwrap();
    assert_eq!(r.items[0].1, MissingItem::Present);

    // No URL for a blob that no record of the account references (with
    // references, `entry.rs` downloads both ways), nor for an unknown one.
    let u: UrlsResponse = ts
        .call(&tok, "/v1/media/urls", &UrlsRequest(vec![sha, [7; 32]]))
        .unwrap();
    assert_eq!(u.0, vec![(sha, None), ([7; 32], None)]);
    let no_redirect = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let r = no_redirect
        .get(format!("{}/v1/media/{}", ts.url, hex(&sha)))
        .bearer_auth(&tok)
        .send()
        .unwrap();
    assert_eq!(r.status(), 404);
    let stored = ts
        .rt
        .block_on(
            ts.state
                .objects()
                .get_async(&format!("blobs/{}", hex(&sha))),
        )
        .unwrap()
        .unwrap();
    assert_eq!(stored, data);
    // No URL writes to blobs/: a presigned PUT exists only for staging keys,
    // and an unsigned write is refused.
    let blob_url = format!(
        "{}/{}/blobs/{}",
        infra().minio_endpoint,
        ts.bucket,
        hex(&sha)
    );
    assert_eq!(
        ts.http.put(&blob_url).body("evil").send().unwrap().status(),
        403
    );

    // A wrong file never becomes available.
    let right = sha256(b"right");
    let r: MissingResponse = ts
        .call(
            &tok,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![(right, 5)],
            },
        )
        .unwrap();
    let MissingItem::Upload {
        staging_key,
        plan: UploadPlan::Single { url },
    } = &r.items[0].1
    else {
        panic!()
    };
    ts.http
        .put(url)
        .body("wrong")
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    let c: CommitResponse = ts
        .call(
            &tok,
            "/v1/media/commit",
            &CommitRequest {
                staging_keys: vec![staging_key.clone()],
            },
        )
        .unwrap();
    assert_eq!(c.results[0].1, CommitResult::HashMismatch);
    let r = no_redirect
        .get(format!("{}/v1/media/{}", ts.url, hex(&right)))
        .bearer_auth(&tok)
        .send()
        .unwrap();
    assert_eq!(r.status(), 404);

    // Multipart (> 16 MiB): the device uploads parts, the server completes.
    let big: Vec<u8> = (0..(16 * 1024 * 1024 + 4096))
        .map(|i| (i * 31 % 251) as u8)
        .collect();
    let bsha = sha256(&big);
    let r: MissingResponse = ts
        .call(
            &tok,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![(bsha, big.len() as u64)],
            },
        )
        .unwrap();
    let MissingItem::Upload {
        staging_key,
        plan:
            UploadPlan::Multipart {
                part_bytes,
                part_urls,
                ..
            },
    } = &r.items[0].1
    else {
        panic!("{r:?}")
    };
    assert_eq!(part_urls.len(), 3);
    for (i, url) in part_urls.iter().enumerate() {
        let lo = i * *part_bytes as usize;
        let hi = (lo + *part_bytes as usize).min(big.len());
        let r = ts.http.put(url).body(big[lo..hi].to_vec()).send().unwrap();
        assert!(r.status().is_success(), "part {i}: {}", r.text().unwrap());
    }
    let c: CommitResponse = ts
        .call(
            &tok,
            "/v1/media/commit",
            &CommitRequest {
                staging_keys: vec![staging_key.clone()],
            },
        )
        .unwrap();
    assert_eq!(c.results[0].1, CommitResult::Stored);
    let got = ts
        .rt
        .block_on(
            ts.state
                .objects()
                .get_async(&format!("blobs/{}", hex(&bsha))),
        )
        .unwrap()
        .unwrap();
    assert_eq!(sha256(&got), bsha);

    // Copy only if absent.
    let objects = ts.state.objects().clone();
    ts.rt.block_on(async {
        objects
            .put_async("uploads/t/x", b"one".to_vec())
            .await
            .unwrap();
        assert!(
            objects
                .copy_if_absent_async("uploads/t/x", "blobs/copy-test")
                .await
                .unwrap()
        );
        objects
            .put_async("uploads/t/y", b"two".to_vec())
            .await
            .unwrap();
        assert!(
            !objects
                .copy_if_absent_async("uploads/t/y", "blobs/copy-test")
                .await
                .unwrap()
        );
        assert_eq!(
            objects.get_async("blobs/copy-test").await.unwrap().unwrap(),
            b"one"
        );
    });

    // GC: unreferenced for 30 days, then deleted (no record references the
    // blobs, since the default hooks report no media references).
    maintenance_at(&ts, now_ms() + 31 * 24 * 3600 * 1000);
    assert_eq!(
        ts.rt
            .block_on(
                ts.state
                    .objects()
                    .get_async(&format!("blobs/{}", hex(&sha)))
            )
            .unwrap(),
        None
    );
    assert_eq!(
        ts.psql(&format!(
            "SELECT count(*) FROM account_media WHERE sha256 = '\\x{}'",
            hex(&sha)
        )),
        "0"
    );
}

// ---- snapshots ----

#[test]
fn snapshot_download_with_ranges() {
    let ts = TestServer::start();
    let tok = ts.token("snap");
    let mut a = device(hooks(), 9);
    for i in 0..40 {
        create(&mut a, &format!("n{i}"), &format!("value {i}"));
    }
    let mut ta = ts.transport(&tok);
    sync_done(&mut a, &mut ta);
    let info = ta.snapshot_info().unwrap();
    assert_eq!(info.seq, 40);
    let url = format!("{}/v1/snapshot/{}", ts.url, hex(&info.hash));
    let get = |range: Option<&str>| {
        let mut r = ts.http.get(&url).bearer_auth(&tok);
        if let Some(x) = range {
            r = r.header("range", x);
        }
        r.send().unwrap()
    };
    let full = get(None);
    assert_eq!(full.status(), 200);
    assert_eq!(full.headers()["accept-ranges"], "bytes");
    let full = full.bytes().unwrap().to_vec();
    assert_eq!(full.len() as u64, info.size);
    assert_eq!(blake3_hash(&full), info.hash);

    let r = get(Some("bytes=0-99"));
    assert_eq!(r.status(), 206);
    assert_eq!(
        r.headers()["content-range"].to_str().unwrap(),
        format!("bytes 0-99/{}", info.size)
    );
    assert_eq!(&r.bytes().unwrap()[..], &full[..100]);
    let r = get(Some("bytes=-50"));
    assert_eq!(r.status(), 206);
    assert_eq!(&r.bytes().unwrap()[..], &full[full.len() - 50..]);
    let r = get(Some("bytes=1000-"));
    assert_eq!(&r.bytes().unwrap()[..], &full[1000..]);
    let r = get(Some(&format!("bytes={}-", info.size)));
    assert_eq!(r.status(), 416);
    assert_eq!(
        r.headers()["content-range"].to_str().unwrap(),
        format!("bytes */{}", info.size)
    );

    // A new device installs it in 256 KiB ranges and continues normally.
    let mut b = device(hooks(), 10);
    b.fetch_snapshot(&mut ts.transport(&tok)).unwrap();
    assert_eq!(
        b.record(&RecordKey::new(NOTE, "n7"))
            .unwrap()
            .unwrap()
            .value(1),
        Some(&text("value 7")[..])
    );
    create(&mut b, "after", "snapshot");
    sync_done(&mut b, &mut ts.transport(&tok));
    sync_done(&mut a, &mut ta);
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());

    // The snapshot is in Postgres and object storage, not in the process:
    // a new server (a restart, or another instance) serves the same file
    // and reuses it.
    let (db, bucket) = (ts.db.clone(), ts.bucket.clone());
    drop(ta);
    drop(ts);
    let ts = TestServer::start_with(Options {
        db: Some(db),
        bucket: Some(bucket),
        ..Options::default()
    });
    let tok = ts.token("snap");
    let r = ts
        .http
        .get(format!("{}/v1/snapshot/{}", ts.url, hex(&info.hash)))
        .bearer_auth(&tok)
        .header("range", "bytes=0-99")
        .send()
        .unwrap();
    assert_eq!(r.status(), 206);
    assert_eq!(&r.bytes().unwrap()[..], &full[..100]);
    assert_eq!(ts.transport(&tok).snapshot_info().unwrap().hash, info.hash);
}

// ---- push ----

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<PushMessage>>>);

impl PushSender for Recorder {
    fn send<'a>(&'a self, msg: &'a PushMessage) -> PushFuture<'a> {
        self.0.lock().unwrap().push(msg.clone());
        Box::pin(async { Ok(()) })
    }
}

#[test]
fn push_registration_and_silent_push() {
    let rec = Recorder::default();
    let ts = TestServer::start_with(Options {
        push: Arc::new(rec.clone()),
        ..Options::default()
    });
    let tok = ts.token("pushy");
    let (mut a, b) = (device(hooks(), 11), device(hooks(), 12));
    let reg = |d: &Device, platform: Option<&str>, token: Option<&str>| {
        ts.http
            .post(format!("{}/v1/push/register", ts.url))
            .bearer_auth(&tok)
            .json(&serde_json::json!({"device_id": d.device_id().unwrap().to_string(), "platform": platform, "token": token}))
            .send()
            .unwrap()
            .status()
            .as_u16()
    };
    assert_eq!(reg(&b, Some("apns"), Some("tok-b")), 204);
    assert_eq!(reg(&a, Some("fcm"), Some("tok-a")), 204);
    assert_eq!(reg(&a, Some("pager"), Some("x")), 400);
    create(&mut a, "n", "v");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert!(eventually(Duration::from_secs(30), || !rec
        .0
        .lock()
        .unwrap()
        .is_empty()));
    // The pushes of one commit go out together: a push to the sender
    // would be here by now.
    std::thread::sleep(Duration::from_millis(300));
    let msgs = rec.0.lock().unwrap().clone();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert_eq!(msgs[0].token, "tok-b");
    assert_eq!(msgs[0].head, 1);
    // Clearing the target stops pushes.
    assert_eq!(reg(&b, None, None), 204);
    assert_eq!(
        ts.psql(
            "SELECT count(*) FROM devices WHERE account_id = 'pushy' AND push_token IS NOT NULL"
        ),
        "1"
    );
}

// ---- static files, health ----

#[test]
fn web_app_static_files_and_health() {
    let dir = std::env::temp_dir().join(format!("inza-web-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<!doctype html>INDEX").unwrap();
    std::fs::write(dir.join("assets/app.js"), "console.log(1)").unwrap();
    std::fs::write(dir.join("sw.js"), "self.x = 1").unwrap();
    let ts = TestServer::start_with(Options {
        web_dir: Some(dir.clone()),
        ..Options::default()
    });
    let get = |p: &str| {
        let r = ts.http.get(format!("{}{p}", ts.url)).send().unwrap();
        (r.status().as_u16(), r.text().unwrap())
    };
    assert_eq!(get("/"), (200, "<!doctype html>INDEX".into()));
    assert_eq!(get("/assets/app.js"), (200, "console.log(1)".into()));
    assert_eq!(get("/decks/jlpt/n5"), (200, "<!doctype html>INDEX".into()));
    assert_eq!(get("/v1/nothing-here").0, 404);
    assert_eq!(get("/healthz"), (200, "ok".into()));

    // Hashed build files are cached for good; the app shell is checked on
    // every load, so a new build shows at once. A missing asset is not the
    // app shell.
    let head = |p: &str, encoding: Option<&str>| {
        let mut r = ts.http.get(format!("{}{p}", ts.url));
        if let Some(e) = encoding {
            r = r.header("accept-encoding", e);
        }
        let r = r.send().unwrap();
        let h = |n: &str| r.headers().get(n).map(|v| v.to_str().unwrap().to_string());
        (
            r.status().as_u16(),
            h("cache-control"),
            h("content-encoding"),
        )
    };
    let immutable = Some("public, max-age=31536000, immutable".to_string());
    assert_eq!(head("/assets/app.js", None), (200, immutable.clone(), None));
    assert_eq!(head("/", None), (200, Some("no-cache".into()), None));
    assert_eq!(head("/study", None), (200, Some("no-cache".into()), None));
    // The service worker has a fixed name: cached for good, a new build
    // would never reach the browser.
    assert_eq!(head("/sw.js", None), (200, Some("no-cache".into()), None));
    assert_eq!(head("/assets/gone-1234.js", None), (404, None, None));
    // The core as WASM is several MiB: compressed when the client takes it.
    std::fs::write(dir.join("assets/core.wasm"), vec![7u8; 64 * 1024]).unwrap();
    for (accept, encoding) in [("br", "br"), ("gzip", "gzip"), ("identity", "")] {
        let (status, cache, enc) = head("/assets/core.wasm", Some(accept));
        assert_eq!((status, cache), (200, immutable.clone()), "{accept}");
        assert_eq!(enc.unwrap_or_default(), encoding, "{accept}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The headers of a real client build of `apps/web` (`bun run build`):
/// every file it has is served with the type the browser needs
/// (`WebAssembly.instantiateStreaming` refuses WASM of another type) and
/// the right cache rule, and client routes get the app shell. The build
/// is in `INZA_TEST_WEB_DIR`, else in `apps/web/dist/client`; without one,
/// the test says so and passes.
#[test]
fn web_app_headers_on_a_real_build() {
    let dir = std::env::var_os("INZA_TEST_WEB_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/web/dist/client")
        });
    if !dir.join("index.html").exists() {
        eprintln!("no web build in {}: skipped", dir.display());
        return;
    }
    let ts = TestServer::start_with(Options {
        web_dir: Some(dir.clone()),
        ..Options::default()
    });
    let get = |p: &str| {
        let r = ts
            .http
            .get(format!("{}{p}", ts.url))
            .header("accept-encoding", "br")
            .send()
            .unwrap();
        let h = |n: &str| {
            r.headers()
                .get(n)
                .map(|v| v.to_str().unwrap().to_string())
                .unwrap_or_default()
        };
        (
            r.status().as_u16(),
            h("content-type"),
            h("cache-control"),
            h("content-encoding"),
        )
    };
    let shell = std::fs::read(dir.join("index.html")).unwrap();
    for p in ["/", "/study", "/deck/example%2Fkaishi", "/settings"] {
        let (status, ct, cache, _) = get(p);
        assert_eq!(status, 200, "{p}");
        assert!(ct.starts_with("text/html"), "{p}: {ct}");
        assert_eq!(cache, "no-cache", "{p}");
    }
    assert_eq!(
        ts.http
            .get(format!("{}/study", ts.url))
            .send()
            .unwrap()
            .bytes()
            .unwrap(),
        shell
    );
    let types = [
        ("js", "text/javascript"),
        ("css", "text/css"),
        ("wasm", "application/wasm"),
        ("woff2", "font/woff2"),
        // Browsers load fonts of either type.
        ("woff", "application/font-woff"),
        ("svg", "image/svg+xml"),
        ("html", "text/html"),
    ];
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    let mut files = vec![dir.clone()];
    while let Some(d) = files.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                files.push(p);
                continue;
            }
            let rel = p
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let ext = p
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let (status, ct, cache, enc) = get(&format!("/{rel}"));
            let len = std::fs::metadata(&p).unwrap().len();
            assert_eq!(status, 200, "{rel}");
            let want = types
                .iter()
                .find(|(e, _)| *e == ext)
                .unwrap_or_else(|| panic!("{rel}: a file type the test does not know"))
                .1;
            assert!(ct.starts_with(want), "{rel}: {ct}, not {want}");
            let hashed = rel.starts_with("assets/");
            let want_cache = if hashed {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            assert_eq!(cache, want_cache, "{rel}");
            // Text and WASM are compressed; fonts are compressed already.
            if ["js", "css", "wasm", "html", "svg"].contains(&ext.as_str()) && len > 1024 {
                assert_eq!(enc, "br", "{rel}");
            }
            *seen.entry(ext).or_default() += 1;
        }
    }
    eprintln!("checked the headers of {seen:?}");
    for ext in ["js", "css", "wasm", "html"] {
        assert!(seen.contains_key(ext), "the build has no .{ext} file");
    }
    // A file the build does not have is 404 under /assets/, the shell
    // elsewhere.
    assert_eq!(get("/assets/no-such-file-0000.js").0, 404);
}

// ---- restore: new epoch ----

#[test]
fn new_epoch_moves_heads_up_by_2_pow_40() {
    let ts = TestServer::start();
    let tok = ts.token("epoch");
    let mut a = device(hooks(), 13);
    create(&mut a, "n1", "before");
    create(&mut a, "n2", "before");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert_eq!(
        ts.psql("SELECT head_seq FROM accounts WHERE account_id = 'epoch'"),
        "2"
    );
    let before = ts.transport(&tok).snapshot_info().unwrap();
    assert_eq!(before.seq, 2);
    // As if the account was written on another database (a restore).
    ts.psql("UPDATE accounts SET epoch = '\\x0000000000000001000000010000000a'::bytea WHERE account_id = 'epoch'");
    let (db, bucket) = (ts.db.clone(), ts.bucket.clone());
    let jwks = |ts: &TestServer| -> serde_json::Value {
        let r = ts.http.get(format!("{}/dev-issuer/jwks", ts.url)).send();
        r.unwrap().json().unwrap()
    };
    let keys = jwks(&ts);
    drop(ts);
    let ts = TestServer::start_with(Options {
        db: Some(db),
        bucket: Some(bucket),
        ..Options::default()
    });
    // The dev issuer keeps its key across restarts (a test server's
    // issuer URL names its port, so the token is new anyway).
    assert_eq!(jwks(&ts), keys);
    let tok = ts.token("epoch");
    let head = 2u64 + (1 << 40);
    assert_eq!(
        ts.psql("SELECT head_seq FROM accounts WHERE account_id = 'epoch'"),
        head.to_string()
    );
    // Old base versions are older than every new version: A's edit with a
    // base from before is applied (no one changed it), and new events get
    // seqs after the jump.
    // The snapshot from before the jump is not reused: the new one is at
    // the moved head, so a device that installs it continues after it.
    let after = ts.transport(&tok).snapshot_info().unwrap();
    assert_ne!(after.hash, before.hash);
    assert_eq!(after.seq, head);
    let mut c = device(hooks(), 15);
    c.fetch_snapshot(&mut ts.transport(&tok)).unwrap();
    sync_done(&mut c, &mut ts.transport(&tok));
    edit(&mut a, "n1", 1, "after");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert_eq!(
        ts.psql("SELECT max(seq) FROM events WHERE account_id = 'epoch'"),
        (head + 1).to_string()
    );
    let mut b = device(hooks(), 14);
    sync_done(&mut b, &mut ts.transport(&tok));
    assert_eq!(
        b.record(&RecordKey::new(NOTE, "n1"))
            .unwrap()
            .unwrap()
            .value(1),
        Some(&text("after")[..])
    );
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
    sync_done(&mut c, &mut ts.transport(&tok));
    assert_eq!(c.confirmed_digest().unwrap(), a.confirmed_digest().unwrap());
}

// ---- contracts and edge cases ----

/// POSTs raw bytes with a content type.
fn post_raw(
    ts: &TestServer,
    tok: &str,
    path: &str,
    ct: &str,
    body: Vec<u8>,
) -> reqwest::blocking::Response {
    ts.http
        .post(format!("{}{path}", ts.url))
        .bearer_auth(tok)
        .header("content-type", ct)
        .body(body)
        .send()
        .unwrap()
}

/// A §8.2 response over HTTP; panics unless it is `Ok`.
fn sync_ok(ts: &TestServer, tok: &str, req: &SyncRequest) -> SyncOk {
    match ts.call::<_, SyncResponse>(tok, "/v1/sync", req) {
        Ok(SyncResponse::Ok(ok)) => ok,
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_account_route_needs_a_valid_token() {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
    let ts = TestServer::start();
    let h = hex(&[1u8; 32]);
    let routes: Vec<(&str, String)> = vec![
        ("POST", "/v1/sync".into()),
        ("GET", "/v1/sync/live".into()),
        ("GET", "/v1/sync/buckets".into()),
        ("POST", "/v1/sync/buckets".into()),
        ("POST", "/v1/sync/repair".into()),
        ("GET", "/v1/snapshot".into()),
        ("GET", format!("/v1/snapshot/{h}")),
        ("POST", "/v1/media/missing".into()),
        ("POST", "/v1/media/commit".into()),
        ("POST", "/v1/media/urls".into()),
        ("GET", format!("/v1/media/{h}")),
        ("POST", "/v1/push/register".into()),
        ("GET", "/v1/api/me".into()),
        ("GET", "/v1/api/tools".into()),
        ("POST", "/v1/api/tools/list_decks".into()),
        ("POST", "/v1/api/ops/decks".into()),
        ("POST", "/mcp".into()),
    ];
    let now = now_ms() as u64 / 1000;
    let claims = serde_json::json!({"iss": format!("{}/dev-issuer", ts.url), "aud": ts.url, "sub": "x", "iat": now, "exp": now + 600});
    // A token signed with HMAC (a key confusion attack: the verifier must
    // accept only asymmetric algorithms), and an unsigned one.
    let hs256 = jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(b"secret"),
    )
    .unwrap();
    let none = format!(
        "{}.{}.",
        B64.encode(br#"{"alg":"none","typ":"JWT"}"#),
        B64.encode(claims.to_string())
    );
    let bad = [
        None,
        Some("garbage".to_string()),
        Some(hs256),
        Some(none),
        // An empty `sub` would be one account shared by every such token.
        Some(ts.token("")),
        Some(ts.token_json(serde_json::json!({"sub": "x", "ttl_s": -120}))),
    ];
    for (method, path) in &routes {
        for tok in &bad {
            let mut r = if *method == "GET" {
                ts.http.get(format!("{}{path}", ts.url))
            } else {
                ts.http.post(format!("{}{path}", ts.url))
            };
            if let Some(t) = tok {
                r = r.bearer_auth(t);
            }
            let r = r.send().unwrap();
            assert_eq!(r.status(), 401, "{method} {path} with {tok:?}");
            let www = r
                .headers()
                .get("www-authenticate")
                .map(|v| v.to_str().unwrap().to_string())
                .unwrap_or_default();
            assert!(
                www.starts_with("Bearer resource_metadata="),
                "{method} {path}: {www}"
            );
            if tok.is_some() {
                assert!(
                    www.contains("error=\"invalid_token\""),
                    "{method} {path}: {www}"
                );
            }
        }
    }
    // Public: health, the resource metadata, the format help.
    for p in [
        "/healthz",
        "/.well-known/oauth-protected-resource",
        "/v1/api/help",
        "/v1/api/help/cloze",
    ] {
        assert_eq!(
            ts.http
                .get(format!("{}{p}", ts.url))
                .send()
                .unwrap()
                .status(),
            200,
            "{p}"
        );
    }
    assert_eq!(
        ts.http
            .get(format!("{}/v1/api/me", ts.url))
            .bearer_auth(ts.token("x"))
            .send()
            .unwrap()
            .status(),
        200
    );

    // When the issuer's keys cannot be fetched, a valid-looking token gets
    // 503, not 401: a 401 tells the client to sign in again.
    let closed = listen().local_addr().unwrap().port();
    let ts2 = TestServer::start_with(Options {
        jwks_url: Some(format!("http://127.0.0.1:{closed}/jwks")),
        ..Options::default()
    });
    let r = ts2
        .http
        .get(format!("{}/v1/sync/buckets", ts2.url))
        .bearer_auth(ts2.token("x"))
        .send()
        .unwrap();
    assert_eq!(r.status(), 503);
    let r = ts2
        .http
        .post(format!("{}/mcp", ts2.url))
        .bearer_auth(ts2.token("x"))
        .send()
        .unwrap();
    assert_eq!(r.status(), 503);
}

/// Every route that reads or writes account data works on the caller's
/// account only (SYNC_DESIGN §3: sync never crosses accounts). Alice has
/// data behind each route, and reads it first, so any cache holds it; then
/// bob, with a valid token, asks every route for it. The live socket, MCP,
/// idempotency keys, undo, confirmation tokens and media references have
/// their own tests (`live_sockets_…`, `entry.rs`).
#[test]
fn every_account_route_keeps_accounts_apart() {
    use inza_sync::protocol::{BucketDigests, BucketItems};
    let pushes = Recorder::default();
    let ts = TestServer::start_with(Options {
        push: Arc::new(pushes.clone()),
        ..Options::default()
    });
    let (alice, bob) = (ts.token("iso-alice"), ts.token("iso-bob"));
    let mut a = device(hooks(), 50);
    for i in 0..10 {
        create(&mut a, &format!("a{i}"), "alice-secret");
    }
    sync_done(&mut a, &mut ts.transport(&alice));
    let api = |tok: &str, path: &str, body: serde_json::Value| {
        let r = ts
            .http
            .post(format!("{}{path}", ts.url))
            .bearer_auth(tok)
            .json(&body)
            .send()
            .unwrap();
        (r.status().as_u16(), r.text().unwrap())
    };
    let (st, r) = api(
        &alice,
        "/v1/api/tools/create_deck",
        serde_json::json!({"id": "me/alice-deck", "title": "alice-secret", "idempotency_key": "k"}),
    );
    assert_eq!(st, 200, "{r}");
    // A blob, and an open upload.
    let upload = |tok: &str, data: &[u8]| -> (String, String) {
        let r: MissingResponse = ts
            .call(
                tok,
                "/v1/media/missing",
                &MissingRequest {
                    items: vec![(sha256(data), data.len() as u64)],
                },
            )
            .unwrap();
        let MissingItem::Upload {
            staging_key,
            plan: UploadPlan::Single { url },
        } = &r.items[0].1
        else {
            panic!("{r:?}")
        };
        (staging_key.clone(), url.clone())
    };
    let put = |url: &str, data: &[u8]| {
        ts.http
            .put(url)
            .body(data.to_vec())
            .send()
            .unwrap()
            .error_for_status()
            .unwrap();
    };
    let commit = |tok: &str, key: &str| -> CommitResult {
        let c: CommitResponse = ts
            .call(
                tok,
                "/v1/media/commit",
                &CommitRequest {
                    staging_keys: vec![key.to_string()],
                },
            )
            .unwrap();
        c.results[0].1
    };
    let blob = b"alice's blob".to_vec();
    let (k, url) = upload(&alice, &blob);
    put(&url, &blob);
    assert_eq!(commit(&alice, &k), CommitResult::Stored);
    let open = b"alice's open upload".to_vec();
    let (open_key, open_url) = upload(&alice, &open);
    let reg = |tok: &str, token: &str| {
        let r = ts
            .http
            .post(format!("{}/v1/push/register", ts.url))
            .bearer_auth(tok)
            .json(&serde_json::json!({"device_id": a.device_id().unwrap().to_string(), "platform": "apns", "token": token}))
            .send()
            .unwrap();
        assert_eq!(r.status(), 204);
    };
    reg(&alice, "alice-push");
    let snap = ts.transport(&alice).snapshot_info().unwrap();
    for op in ["decks", "search", "tags"] {
        let (st, r) = api(&alice, &format!("/v1/api/ops/{op}"), serde_json::json!({}));
        assert_eq!(st, 200, "{op}: {r}");
    }
    let (_, r) = api(&alice, "/v1/api/tools/list_decks", serde_json::json!({}));
    assert!(r.contains("alice-secret"), "{r}");

    // Bob has as many events as alice, so his head is hers: a cache or a
    // query that checks the head but not the account would answer with
    // her data.
    let head: u64 = ts
        .psql("SELECT head_seq FROM accounts WHERE account_id = 'iso-alice'")
        .parse()
        .unwrap();
    let mut b = device(hooks(), 51);
    for i in 0..head {
        create(&mut b, &format!("b{i}"), "bob-data");
    }
    sync_done(&mut b, &mut ts.transport(&bob));
    assert_eq!(b.build_request().unwrap().cursor, head);
    assert!(b.record(&RecordKey::new(NOTE, "a0")).unwrap().is_none());
    let mut tb = ts.transport(&bob);
    let BucketDigests {
        head: bh, digests, ..
    } = tb.bucket_digests().unwrap();
    assert_eq!(bh, head);
    assert_eq!(
        inza_sync::digest::Digest::sum(&digests),
        b.confirmed_digest().unwrap()
    );
    let all: Vec<u8> = (0..=255).collect();
    let BucketItems { buckets, .. } = tb.bucket_items(&all).unwrap();
    let ids: Vec<&[u8]> = buckets
        .iter()
        .flat_map(|c| &c.records)
        .map(|(k, _)| k.id.as_bytes())
        .collect();
    assert_eq!(ids.len() as u64, head);
    assert!(ids.iter().all(|id| id.starts_with(b"b")), "{ids:?}");
    // Snapshots: bob's own; alice's file is not found.
    let bs = tb.snapshot_info().unwrap();
    assert_eq!((bs.seq, bs.digest), (head, b.confirmed_digest().unwrap()));
    assert_ne!(bs.hash, snap.hash);
    let r = ts
        .http
        .get(format!("{}/v1/snapshot/{}", ts.url, hex(&snap.hash)))
        .bearer_auth(&bob)
        .send()
        .unwrap();
    assert_eq!(r.status(), 404);
    // Media: alice's blob is not present for bob (he must upload the
    // bytes), has no URL, and alice's open upload is not his to commit.
    let r: MissingResponse = ts
        .call(
            &bob,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![(sha256(&blob), blob.len() as u64)],
            },
        )
        .unwrap();
    assert!(matches!(r.items[0].1, MissingItem::Upload { .. }), "{r:?}");
    let u: UrlsResponse = ts
        .call(&bob, "/v1/media/urls", &UrlsRequest(vec![sha256(&blob)]))
        .unwrap();
    assert_eq!(u.0, vec![(sha256(&blob), None)]);
    let r = ts
        .http
        .get(format!("{}/v1/media/{}", ts.url, hex(&sha256(&blob))))
        .bearer_auth(&bob)
        .send()
        .unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(commit(&bob, &open_key), CommitResult::Missing);
    // Push: bob's registration with alice's device ID is bob's own row.
    reg(&bob, "bob-push");
    assert_eq!(
        ts.psql(
            "SELECT account_id || '=' || push_token FROM devices WHERE push_token IS NOT NULL ORDER BY 1"
        ),
        "iso-alice=alice-push\niso-bob=bob-push"
    );
    // A change of alice wakes her device, not bob's.
    let mut a3 = device(hooks(), 53);
    create(&mut a3, "a-late", "alice-secret");
    sync_done(&mut a3, &mut ts.transport(&alice));
    assert!(eventually(Duration::from_secs(30), || pushes
        .0
        .lock()
        .unwrap()
        .iter()
        .any(|m| m.token == "alice-push")));
    std::thread::sleep(Duration::from_millis(300));
    let tokens: Vec<String> = pushes
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|m| m.token.clone())
        .collect();
    assert!(!tokens.contains(&"bob-push".to_string()), "{tokens:?}");
    // The API.
    let r: serde_json::Value = ts
        .http
        .get(format!("{}/v1/api/me", ts.url))
        .bearer_auth(&bob)
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(r["account"], "iso-bob");
    for (path, args) in [
        ("/v1/api/ops/decks", serde_json::json!({})),
        ("/v1/api/ops/search", serde_json::json!({})),
        ("/v1/api/ops/tags", serde_json::json!({})),
        (
            "/v1/api/ops/deck",
            serde_json::json!({"id": "me/alice-deck"}),
        ),
        ("/v1/api/tools/list_decks", serde_json::json!({})),
        ("/v1/api/tools/stats", serde_json::json!({})),
        (
            "/v1/api/tools/export_deck",
            serde_json::json!({"deck": "me/alice-deck"}),
        ),
    ] {
        let (st, r) = api(&bob, path, args);
        assert!(st < 500, "{path}: {st} {r}");
        assert!(!r.contains("alice-secret"), "{path} told bob: {r}");
    }
    let json = |path: &str| -> serde_json::Value {
        serde_json::from_str(&api(&bob, path, serde_json::json!({})).1).unwrap()
    };
    for decks in [
        json("/v1/api/ops/decks")["result"].clone(),
        json("/v1/api/tools/list_decks"),
    ] {
        let ids: Vec<&str> = decks
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids.len() as u64, head, "{ids:?}");
        assert!(ids.iter().all(|id| id.starts_with('b')), "{ids:?}");
    }

    // Alice's data is all still there: her open upload commits, and a new
    // device of hers gets every record.
    put(&open_url, &open);
    assert_eq!(commit(&alice, &open_key), CommitResult::Stored);
    sync_done(&mut a, &mut ts.transport(&alice));
    let mut a2 = device(hooks(), 52);
    sync_done(&mut a2, &mut ts.transport(&alice));
    assert_eq!(
        a2.confirmed_digest().unwrap(),
        a.confirmed_digest().unwrap()
    );
}

/// Replaces one envelope field of an encoded event (0: device ID, 2: kind).
fn rewrite(event: &[u8], key: u64, value: ciborium::value::Value) -> Vec<u8> {
    use ciborium::value::Value;
    let Value::Map(mut m) = cbor::from_bytes(event).unwrap() else {
        panic!("map")
    };
    for (k, v) in m.iter_mut() {
        if *k == Value::Integer(key.into()) {
            *v = value.clone();
        }
    }
    cbor::to_bytes(&Value::Map(m))
}

#[test]
fn sync_results_and_resets_through_postgres() {
    use inza_sync::event::Event;
    use inza_sync::protocol::{EventResult, ResetReason};
    let ts = TestServer::start();
    let tok = ts.token("results");
    let mut a = device(hooks(), 20);
    create(&mut a, "n1", "one");
    create(&mut a, "n2", "two");
    let req = a.build_request().unwrap();
    assert_eq!(req.batch.len(), 2);
    let id = |b: &[u8]| Event::decode_envelope(b).unwrap().id;
    let (id1, id2) = (id(&req.batch[0]), id(&req.batch[1]));

    // A gap: device_seq 2 before 1. Nothing is stored.
    let ok = sync_ok(
        &ts,
        &tok,
        &SyncRequest {
            batch: vec![req.batch[1].clone()],
            ..req.clone()
        },
    );
    assert_eq!(ok.results, vec![(id2, EventResult::Gap)]);
    assert_eq!((ok.head, ok.device_high_seq), (0, 0));
    // An unknown kind: `unsupported`, processing stops, and the event does
    // not use its device_seq.
    let unknown = SyncRequest {
        batch: vec![
            rewrite(
                &req.batch[0],
                2,
                ciborium::value::Value::Integer(999.into()),
            ),
            req.batch[1].clone(),
        ],
        ..req.clone()
    };
    let ok = sync_ok(&ts, &tok, &unknown);
    assert_eq!(ok.results, vec![(id1, EventResult::Unsupported)]);
    assert_eq!(ok.head, 0);
    // The real batch: both stored, in order.
    let ok = sync_ok(&ts, &tok, &req);
    assert!(
        matches!(ok.results[..], [(i1, EventResult::Stored { seq: 1, .. }), (i2, EventResult::Stored { seq: 2, .. })] if i1 == id1 && i2 == id2),
        "{:?}",
        ok.results
    );
    assert_eq!((ok.head, ok.device_high_seq), (2, 2));
    a.handle_response(SyncResponse::Ok(ok)).unwrap();

    // Another install with the same device ID (a restored backup) and other
    // content: `device_id_clash`, and the stored event is unchanged.
    let mut twin = device(hooks(), 23);
    create(&mut twin, "other", "content");
    let a_id = ciborium::value::Value::Bytes(a.device_id().unwrap().0.to_vec());
    let tbatch = vec![rewrite(&twin.build_request().unwrap().batch[0], 0, a_id)];
    let treq = SyncRequest {
        batch: tbatch,
        ..req.clone()
    };
    let ok = sync_ok(&ts, &tok, &treq);
    assert_eq!(ok.results, vec![(id1, EventResult::DeviceIdClash)]);
    assert_eq!(ok.head, 2);
    assert_eq!(
        ts.psql("SELECT count(*) FROM events WHERE account_id = 'results'"),
        "2"
    );

    // Resets (§9.2): a cursor beyond head, a cursor hash that differs, an
    // epoch that is not the server's.
    let base = a.build_request().unwrap();
    assert_eq!(base.cursor, 2);
    let reset = |r: SyncRequest| match ts.call::<_, SyncResponse>(&tok, "/v1/sync", &r) {
        Ok(SyncResponse::Reset(i)) => i,
        other => panic!("{other:?}"),
    };
    let i = reset(SyncRequest {
        cursor: 3,
        ..base.clone()
    });
    assert_eq!(
        (i.reason, i.head, i.device_high_seq),
        (ResetReason::CursorAhead, 2, 2)
    );
    assert_eq!(
        reset(SyncRequest {
            cursor_hash: [7; 32],
            ..base.clone()
        })
        .reason,
        ResetReason::CursorHash
    );
    let other_epoch = inza_sync::types::Epoch([9; 16]);
    assert_eq!(
        reset(SyncRequest {
            epoch: Some(other_epoch),
            ..base.clone()
        })
        .reason,
        ResetReason::Epoch
    );
    // Another account's cursor hash is not this account's: bob at cursor 2
    // with alice's hash is a reset, not a pull of bob's events.
    let bob = ts.token("results-bob");
    let mut b = device(hooks(), 21);
    create(&mut b, "b1", "x");
    create(&mut b, "b2", "x");
    sync_done(&mut b, &mut ts.transport(&bob));
    let i = match ts.call::<_, SyncResponse>(&bob, "/v1/sync", &base) {
        Ok(SyncResponse::Reset(i)) => i,
        other => panic!("{other:?}"),
    };
    assert_eq!(i.reason, ResetReason::CursorHash);
}

#[test]
fn request_size_limits() {
    use inza_sync::wire::{MAX_BATCH_BYTES, MAX_BATCH_EVENTS, MAX_DECOMPRESSED_BYTES};
    let ts = TestServer::start();
    let tok = ts.token("limits");
    let mut a = device(hooks(), 22);
    let base = a.build_request().unwrap();
    let status =
        |path: &str, ct: &str, body: Vec<u8>| post_raw(&ts, &tok, path, ct, body).status().as_u16();
    let status_of = |path: &str, m: &dyn Fn() -> wire::Body| {
        let b = m();
        status(path, b.content_type, b.bytes)
    };

    // A zstd bomb: a small body that decompresses beyond 16 MiB (§8.6).
    let bomb = wire::encode_bytes(vec![0u8; MAX_DECOMPRESSED_BYTES + 1024]);
    assert_eq!(bomb.content_type, CONTENT_TYPE_CBOR_ZSTD);
    let bomb = bomb.bytes;
    assert!(bomb.len() < 64 * 1024);
    assert_eq!(
        status("/v1/sync", CONTENT_TYPE_CBOR_ZSTD, bomb.clone()),
        413
    );
    assert_eq!(
        status("/v1/media/missing", CONTENT_TYPE_CBOR_ZSTD, bomb),
        413
    );
    // An uncompressed body beyond the body limit (4 MiB: a valid batch
    // is at most about 1 MiB compressed).
    assert_eq!(
        status(
            "/v1/sync",
            CONTENT_TYPE_CBOR,
            vec![0u8; inza_server::app::MAX_SYNC_BODY_BYTES + 64 * 1024]
        ),
        413
    );
    // Far beyond it: 413, or the connection closes while the client still
    // sends (the server does not read 12 MiB it refuses).
    let r = ts
        .http
        .post(format!("{}/v1/sync", ts.url))
        .bearer_auth(&tok)
        .header("content-type", CONTENT_TYPE_CBOR)
        .body(vec![0u8; MAX_DECOMPRESSED_BYTES + 128 * 1024])
        .send();
    assert!(r.as_ref().map_or(true, |r| r.status() == 413), "{r:?}");
    // An API body without a length (chunked) over the API body limit.
    let r = ts
        .http
        .post(format!("{}/v1/api/tools/list_decks", ts.url))
        .bearer_auth(&tok)
        .header("content-type", "application/json")
        .body(reqwest::blocking::Body::new(std::io::Cursor::new(vec![
            b' ';
            inza_server::api::MAX_BODY_BYTES
                + 1
        ])))
        .send();
    assert!(r.as_ref().map_or(true, |r| r.status() == 413), "{r:?}");
    // More than 10 000 events, or more than 1 MiB of events, in one batch.
    let many = SyncRequest {
        batch: vec![vec![0xa0]; MAX_BATCH_EVENTS + 1],
        ..base.clone()
    };
    assert_eq!(status_of("/v1/sync", &|| wire::encode(&many)), 413);
    let big = SyncRequest {
        batch: vec![vec![0u8; MAX_BATCH_BYTES / 2 + 1]; 2],
        ..base.clone()
    };
    assert_eq!(status_of("/v1/sync", &|| wire::encode(&big)), 413);
    assert_eq!(
        ts.psql("SELECT count(*) FROM events WHERE account_id = 'limits'"),
        "0"
    );
    // One well-formed event over 512 KiB (§8.6; the core never makes one):
    // stored with outcome `rejected` (§9.5), so it does not block the
    // device's later events.
    let body = Body::RecordCreate {
        key: RecordKey::new(NOTE, "big"),
        fields: vec![(1, text(&"x".repeat(600 * 1024)))],
        tags: vec![],
    };
    let big = inza_sync::event::Event {
        id: inza_sync::types::EventId::new(a.device_id().unwrap(), 1),
        kind_version: body.kind().current_version(),
        device_time: now_ms(),
        group_id: None,
        group_end: false,
        body,
    }
    .encode();
    let ok = sync_ok(
        &ts,
        &tok,
        &SyncRequest {
            batch: vec![big],
            ..base.clone()
        },
    );
    match &ok.results[..] {
        [(_, inza_sync::protocol::EventResult::Stored { seq: 1, outcome })] => assert_eq!(
            outcome.status,
            inza_sync::outcome::OutcomeStatus::Rejected("event too large".into())
        ),
        other => panic!("{other:?}"),
    }

    // Media: item counts per request, and the 100 MiB file limit (§10).
    let missing = MissingRequest {
        items: (0..10_001u32)
            .map(|i| (sha256(&i.to_le_bytes()), 1))
            .collect(),
    };
    assert_eq!(
        status_of("/v1/media/missing", &|| wire::encode(&missing)),
        413
    );
    let commit = CommitRequest {
        staging_keys: (0..1001).map(|i| format!("uploads/limits/{i}")).collect(),
    };
    assert_eq!(
        status_of("/v1/media/commit", &|| wire::encode(&commit)),
        413
    );
    let urls = UrlsRequest((0..1001u32).map(|i| sha256(&i.to_le_bytes())).collect());
    assert_eq!(status_of("/v1/media/urls", &|| wire::encode(&urls)), 413);
    let too_big = inza_sync::media::MAX_BLOB_BYTES + 1;
    let r: MissingResponse = ts
        .call(
            &tok,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![([3; 32], too_big)],
            },
        )
        .unwrap();
    assert_eq!(r.items, vec![([3; 32], MissingItem::TooLarge)]);
    assert_eq!(ts.psql("SELECT count(*) FROM media_uploads"), "0");
    // Bucket items: at most 256 buckets.
    let list = MapW::new()
        .v(
            0,
            ciborium::value::Value::Array((0..257).map(|i| cbor::uint(i % 256)).collect()),
        )
        .build();
    assert_eq!(
        status_of("/v1/sync/buckets", &|| wire::encode_bytes(cbor::to_bytes(
            &list
        ))),
        413
    );
}

#[test]
fn multipart_upload_continues_after_a_failure() {
    let ts = TestServer::start();
    let tok = ts.token("parts");
    let big: Vec<u8> = (0..(16 * 1024 * 1024 + 4096))
        .map(|i| (i * 7 % 253) as u8)
        .collect();
    let sha = sha256(&big);
    let r: MissingResponse = ts
        .call(
            &tok,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![(sha, big.len() as u64)],
            },
        )
        .unwrap();
    let MissingItem::Upload {
        staging_key,
        plan:
            UploadPlan::Multipart {
                part_bytes,
                part_urls,
                ..
            },
    } = &r.items[0].1
    else {
        panic!("{r:?}")
    };
    assert_eq!(part_urls.len(), 3);
    let part = |i: usize| {
        let lo = i * *part_bytes as usize;
        big[lo..(lo + *part_bytes as usize).min(big.len())].to_vec()
    };
    let put = |i: usize| {
        let r = ts.http.put(&part_urls[i]).body(part(i)).send().unwrap();
        assert!(r.status().is_success(), "part {i}: {}", r.text().unwrap());
    };
    let commit = |tok: &str| -> CommitResult {
        let c: CommitResponse = ts
            .call(
                tok,
                "/v1/media/commit",
                &CommitRequest {
                    staging_keys: vec![staging_key.clone()],
                },
            )
            .unwrap();
        c.results[0].1
    };
    // Part 2 failed. The commit must not complete the upload without it:
    // the device uploads the missing part and commits again (§10 step 3).
    put(0);
    put(2);
    assert_eq!(commit(&tok), CommitResult::Missing);
    put(1);
    // A part sent twice (a retry after a lost response) is fine.
    put(1);
    assert_eq!(commit(&tok), CommitResult::Stored);
    let got = ts
        .rt
        .block_on(
            ts.state
                .objects()
                .get_async(&format!("blobs/{}", hex(&sha))),
        )
        .unwrap()
        .unwrap();
    assert!(got == big, "stored blob differs");
    assert_eq!(ts.psql("SELECT count(*) FROM media_uploads"), "0");

    // A staged object of another size than the device declared is refused
    // before the server reads it (a presigned PUT takes a body of any
    // size), even when its hash is right.
    let six = b"abcdef".to_vec();
    let r: MissingResponse = ts
        .call(
            &tok,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![(sha256(&six), 3)],
            },
        )
        .unwrap();
    let MissingItem::Upload {
        staging_key: k6,
        plan: UploadPlan::Single { url },
    } = &r.items[0].1
    else {
        panic!("{r:?}")
    };
    assert!(
        ts.http
            .put(url)
            .body(six.clone())
            .send()
            .unwrap()
            .status()
            .is_success()
    );
    let c: CommitResponse = ts
        .call(
            &tok,
            "/v1/media/commit",
            &CommitRequest {
                staging_keys: vec![k6.clone()],
            },
        )
        .unwrap();
    assert_eq!(c.results, vec![(k6.clone(), CommitResult::HashMismatch)]);
    assert_eq!(
        ts.rt.block_on(ts.state.objects().get_async(k6)).unwrap(),
        None
    );
    assert!(
        !ts.rt
            .block_on(
                ts.state
                    .objects()
                    .exists_async(&format!("blobs/{}", hex(&sha256(&six))))
            )
            .unwrap()
    );

    // A PUT after the commit (the URL stays valid for an hour) leaves a
    // staged object without an upload row: maintenance deletes it. It keeps
    // a staged object whose upload is still open.
    let (done, open) = (b"committed file".to_vec(), b"open upload".to_vec());
    let r: MissingResponse = ts
        .call(
            &tok,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![
                    (sha256(&done), done.len() as u64),
                    (sha256(&open), open.len() as u64),
                ],
            },
        )
        .unwrap();
    let MissingItem::Upload {
        staging_key: dkey,
        plan: UploadPlan::Single { url: durl },
    } = &r.items[0].1
    else {
        panic!("{r:?}")
    };
    let MissingItem::Upload {
        staging_key: okey,
        plan: UploadPlan::Single { url: ourl },
    } = &r.items[1].1
    else {
        panic!("{r:?}")
    };
    assert!(
        ts.http
            .put(durl)
            .body(done.clone())
            .send()
            .unwrap()
            .status()
            .is_success()
    );
    let c: CommitResponse = ts
        .call(
            &tok,
            "/v1/media/commit",
            &CommitRequest {
                staging_keys: vec![dkey.clone()],
            },
        )
        .unwrap();
    assert_eq!(c.results[0].1, CommitResult::Stored);
    assert!(
        ts.http
            .put(durl)
            .body(b"again".to_vec())
            .send()
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        ts.http
            .put(ourl)
            .body(open.clone())
            .send()
            .unwrap()
            .status()
            .is_success()
    );
    maintenance_at(&ts, now_ms());
    assert_eq!(
        ts.rt.block_on(ts.state.objects().get_async(dkey)).unwrap(),
        None
    );
    assert_eq!(
        ts.rt.block_on(ts.state.objects().get_async(okey)).unwrap(),
        Some(open.clone())
    );
    let c: CommitResponse = ts
        .call(
            &tok,
            "/v1/media/commit",
            &CommitRequest {
                staging_keys: vec![okey.clone()],
            },
        )
        .unwrap();
    assert_eq!(c.results[0].1, CommitResult::Stored);
    // The blob holds the checked bytes, not the later PUT.
    let blob = ts
        .rt
        .block_on(
            ts.state
                .objects()
                .get_async(&format!("blobs/{}", hex(&sha256(&done)))),
        )
        .unwrap();
    assert_eq!(blob, Some(done));

    // Staged uploads older than 7 days are deleted; a multipart upload is
    // aborted, so its parts are gone too and its URLs stop working.
    let other: Vec<u8> = big.iter().map(|b| b.wrapping_add(1)).collect();
    let small = b"a small staged file".to_vec();
    let r: MissingResponse = ts
        .call(
            &tok,
            "/v1/media/missing",
            &MissingRequest {
                items: vec![
                    (sha256(&other), other.len() as u64),
                    (sha256(&small), small.len() as u64),
                ],
            },
        )
        .unwrap();
    let MissingItem::Upload {
        staging_key: mkey,
        plan: UploadPlan::Multipart { part_urls, .. },
    } = &r.items[0].1
    else {
        panic!("{r:?}")
    };
    let MissingItem::Upload {
        staging_key: skey,
        plan: UploadPlan::Single { url },
    } = &r.items[1].1
    else {
        panic!("{r:?}")
    };
    let p0 = other[..8 * 1024 * 1024].to_vec();
    assert!(
        ts.http
            .put(&part_urls[0])
            .body(p0.clone())
            .send()
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        ts.http
            .put(url)
            .body(small)
            .send()
            .unwrap()
            .status()
            .is_success()
    );
    maintenance_at(&ts, now_ms() + 8 * 24 * 3600 * 1000);
    assert_eq!(ts.psql("SELECT count(*) FROM media_uploads"), "0");
    assert_eq!(
        ts.rt.block_on(ts.state.objects().get_async(skey)).unwrap(),
        None
    );
    let r = ts.http.put(&part_urls[1]).body(p0).send().unwrap();
    assert_eq!(
        r.status(),
        404,
        "the multipart upload {mkey} was not aborted"
    );
    // The stored blob is not touched (nothing references it yet, but 8 days
    // is less than the 30-day delay).
    assert!(
        ts.rt
            .block_on(
                ts.state
                    .objects()
                    .exists_async(&format!("blobs/{}", hex(&sha)))
            )
            .unwrap()
    );
    // A blob that has had no reference for 31 days, and that another
    // account commits now: the commit restarts the delete delay, so the
    // blob is not collected under the account that just stored it.
    let old = b"an old unreferenced file".to_vec();
    let up = |tok: &str| {
        let r: MissingResponse = ts
            .call(
                tok,
                "/v1/media/missing",
                &MissingRequest {
                    items: vec![(sha256(&old), old.len() as u64)],
                },
            )
            .unwrap();
        let MissingItem::Upload {
            staging_key,
            plan: UploadPlan::Single { url },
        } = &r.items[0].1
        else {
            panic!("{r:?}")
        };
        assert!(
            ts.http
                .put(url)
                .body(old.clone())
                .send()
                .unwrap()
                .status()
                .is_success()
        );
        let c: CommitResponse = ts
            .call(
                tok,
                "/v1/media/commit",
                &CommitRequest {
                    staging_keys: vec![staging_key.clone()],
                },
            )
            .unwrap();
        assert_eq!(c.results[0].1, CommitResult::Stored);
    };
    up(&tok);
    ts.psql(&format!(
        "UPDATE media_blobs SET zero_since = {} WHERE sha256 = '\\x{}'",
        now_ms() - 31 * 24 * 3600 * 1000,
        hex(&sha256(&old))
    ));
    up(&ts.token("parts-other"));
    maintenance_at(&ts, now_ms());
    assert!(
        ts.rt
            .block_on(
                ts.state
                    .objects()
                    .exists_async(&format!("blobs/{}", hex(&sha256(&old))))
            )
            .unwrap()
    );
    assert_eq!(
        ts.psql(&format!(
            "SELECT count(*) FROM media_blobs WHERE sha256 = '\\x{}' AND size IS NOT NULL",
            hex(&sha256(&old))
        )),
        "1"
    );
}

#[test]
fn live_channel_keeps_accounts_apart_and_follows_the_device_cursor() {
    let ts = TestServer::start();
    let (alice, bob) = (ts.token("live-alice"), ts.token("live-bob"));
    let (mut a1, mut a2, mut b1, mut b2) = (
        device(hooks(), 30),
        device(hooks(), 31),
        device(hooks(), 32),
        device(hooks(), 33),
    );
    let mut wa = open_ws(&ts, &alice);
    ws_sync(&ts, &mut wa, &mut a2);
    let mut wb = open_ws(&ts, &bob);
    ws_sync(&ts, &mut wb, &mut b2);

    // A change of alice reaches alice's socket and never bob's.
    create(&mut a1, "secret", "alice only");
    sync_done(&mut a1, &mut ts.transport(&alice));
    let ok = SyncOk::from_cbor(&next_binary(&ts, &mut wa)).unwrap();
    assert_eq!(a2.handle_live(ok).unwrap(), Next::Done);
    assert!(
        a2.record(&RecordKey::new(NOTE, "secret"))
            .unwrap()
            .is_some()
    );
    assert_quiet(&ts, &mut wb, "bob's socket after alice's change");
    // And the other way round.
    create(&mut b1, "bobs", "bob only");
    sync_done(&mut b1, &mut ts.transport(&bob));
    let ok = SyncOk::from_cbor(&next_binary(&ts, &mut wb)).unwrap();
    assert_eq!(b2.handle_live(ok).unwrap(), Next::Done);
    assert_quiet(&ts, &mut wa, "alice's socket after bob's change");

    // A POST of the socket's device moves the socket cursor: the socket
    // does not send the device's own new event back, and the next push
    // starts where the device stands (§8.5: else the device drops it).
    create(&mut a2, "from-post", "x");
    sync_done(&mut a2, &mut ts.transport(&alice));
    assert_quiet(&ts, &mut wa, "alice's socket after its own POST");
    let cursor = a2.build_request().unwrap().cursor;
    create(&mut a1, "later", "y");
    sync_done(&mut a1, &mut ts.transport(&alice));
    let ok = SyncOk::from_cbor(&next_binary(&ts, &mut wa)).unwrap();
    assert_eq!(ok.from_cursor, cursor);
    assert_eq!(a2.handle_live(ok).unwrap(), Next::Done);
    assert!(a2.record(&RecordKey::new(NOTE, "later")).unwrap().is_some());
    assert_eq!(
        a1.confirmed_digest().unwrap(),
        a2.confirmed_digest().unwrap()
    );

    // Bad input closes the socket with the code that names it.
    let mut ws = open_ws(&ts, &alice);
    ts.rt.block_on(ws.send(Ws::Text("hello".into()))).unwrap();
    assert_eq!(close_code(&ts, &mut ws), 1003);
    let mut ws = open_ws(&ts, &alice);
    ts.rt
        .block_on(ws.send(Ws::Binary(b"\xff\x00garbage".to_vec().into())))
        .unwrap();
    assert_eq!(close_code(&ts, &mut ws), 1007);
    // One device per socket.
    let mut ws = open_ws(&ts, &alice);
    ws_sync(&ts, &mut ws, &mut a1);
    let r = a2.build_request().unwrap();
    ts.rt
        .block_on(ws.send(Ws::Binary(wire::encode(&r).bytes.into())))
        .unwrap();
    assert_eq!(close_code(&ts, &mut ws), 1008);
}

#[derive(Clone, Default)]
struct Gone(Arc<Mutex<Vec<PushMessage>>>);

impl PushSender for Gone {
    fn send<'a>(&'a self, msg: &'a PushMessage) -> PushFuture<'a> {
        self.0.lock().unwrap().push(msg.clone());
        Box::pin(async { Err(inza_server::push::PushError::Unregistered) })
    }
}

#[test]
fn push_token_is_removed_when_the_platform_says_unregistered() {
    let gone = Gone::default();
    let ts = TestServer::start_with(Options {
        push: Arc::new(gone.clone()),
        ..Options::default()
    });
    let tok = ts.token("gone");
    let (mut a, b) = (device(hooks(), 34), device(hooks(), 35));
    let r = ts
        .http
        .post(format!("{}/v1/push/register", ts.url))
        .bearer_auth(&tok)
        .json(&serde_json::json!({"device_id": b.device_id().unwrap().to_string(), "platform": "apns", "token": "old"}))
        .send()
        .unwrap();
    assert_eq!(r.status(), 204);
    // An API write (the server device) wakes the devices too.
    let r = ts
        .http
        .post(format!("{}/v1/api/tools/create_deck", ts.url))
        .bearer_auth(&tok)
        .json(&serde_json::json!({"id": "me/x", "title": "X", "idempotency_key": "k"}))
        .send()
        .unwrap();
    assert_eq!(r.status(), 200, "{}", r.text().unwrap());
    assert!(
        eventually(Duration::from_secs(30), || ts.psql(
            "SELECT count(*) FROM devices WHERE account_id = 'gone' AND push_token IS NOT NULL"
        ) == "0"),
        "the token was not removed"
    );
    assert_eq!(gone.0.lock().unwrap().len(), 1);
    // No more pushes to it.
    create(&mut a, "n", "v");
    sync_done(&mut a, &mut ts.transport(&tok));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(gone.0.lock().unwrap().len(), 1);
}

/// A snapshot carries the members of a group that is still open (§5.3,
/// §11), and no member of a complete group.
///
/// Members stay `pending` in the log after their group ends. The query for
/// the open groups' members joined every member of every group and only
/// then dropped the closed ones, so its work grew with every import the
/// account ever made (a 5000-note import: over 10 000 buffers read for no
/// row). It now reads the open groups first.
#[test]
fn snapshot_keeps_the_open_group_pending() {
    let ts = TestServer::start();
    let tok = ts.token("groups");
    let mut a = device(hooks(), 11);
    let mut ta = ts.transport(&tok);
    let group = |a: &mut Device, ids: &[&str]| {
        let bodies = ids
            .iter()
            .map(|&id| Body::RecordCreate {
                key: RecordKey::new(NOTE, id),
                fields: vec![(1, text(id)), (2, text("back"))],
                tags: vec![],
            })
            .collect();
        a.commit(bodies, true).unwrap();
    };
    let big: Vec<String> = (0..5000).map(|i| format!("big{i}")).collect();
    group(&mut a, &big.iter().map(String::as_str).collect::<Vec<_>>());
    group(&mut a, &["c1", "c2"]);
    sync_done(&mut a, &mut ta);
    // Only the first member of the second group reaches the server.
    group(&mut a, &["o1", "o2"]);
    let mut req = a.build_request().unwrap();
    req.batch.truncate(1);
    let r: SyncResponse = ts.call(&tok, "/v1/sync", &req).unwrap();
    assert!(matches!(r, SyncResponse::Ok(_)));

    ts.psql("CREATE EXTENSION IF NOT EXISTS pg_stat_statements");
    let this_db = "(SELECT oid FROM pg_database WHERE datname = current_database())";
    ts.psql(&format!("SELECT pg_stat_statements_reset(0, {this_db}, 0)"));
    let mut b = device(hooks(), 12);
    b.fetch_snapshot(&mut ts.transport(&tok)).unwrap();
    let buffers: u64 = ts
        .psql(&format!(
            "SELECT coalesce(sum(shared_blks_hit + shared_blks_read), 0) FROM pg_stat_statements
              WHERE dbid = {this_db} AND query LIKE '%group_id%'"
        ))
        .parse()
        .unwrap();
    assert!(buffers < 1000, "the open group members: {buffers} buffers");
    let id = |n: &str| RecordKey::new(NOTE, n);
    assert!(b.record(&id("c1")).unwrap().is_some());
    assert!(
        b.record(&id("o1")).unwrap().is_none(),
        "never a half-applied group"
    );
    assert_eq!(b.pending_ids().unwrap().len(), 1);

    sync_done(&mut a, &mut ta);
    sync_done(&mut b, &mut ts.transport(&tok));
    assert!(b.record(&id("o1")).unwrap().is_some() && b.record(&id("o2")).unwrap().is_some());
    assert!(b.pending_ids().unwrap().is_empty());
}

#[test]
fn large_backlog_pages_and_snapshots_are_reused_then_replaced() {
    use inza_sync::wire::MAX_BATCH_BYTES;
    let ts = TestServer::start();
    let tok = ts.token("backlog");
    let (mut a, mut b) = (device(hooks(), 40), device(hooks(), 41));
    create(&mut a, "first", "x");
    sync_done(&mut a, &mut ts.transport(&tok));
    sync_done(&mut b, &mut ts.transport(&tok));
    // Three events of 400 KiB, then more small events than the Postgres
    // reader takes per query (256) and than `snapshot_min_events` (1000).
    for i in 0..3 {
        create(&mut a, &format!("big{i}"), &"x".repeat(400 * 1024));
    }
    for i in 0..1100 {
        create(&mut a, &format!("s{i}"), "small");
    }
    sync_done(&mut a, &mut ts.transport(&tok));
    let head = 1 + 3 + 1100;

    // B pulls the backlog in responses of at most 1 MiB of events (§8.6),
    // in seq order with no gap; the digest comes only with the last page.
    let (mut cursor, mut pages) = (1u64, 0);
    loop {
        let req = b.build_request().unwrap();
        assert_eq!(req.cursor, cursor);
        let ok = sync_ok(&ts, &tok, &req);
        let size: usize = ok
            .events
            .iter()
            .map(|e| e.bytes.as_ref().map_or(0, Vec::len))
            .sum();
        assert!(size <= MAX_BATCH_BYTES, "page of {size} bytes");
        let seqs: Vec<u64> = ok.events.iter().map(|e| e.seq).collect();
        assert_eq!(
            seqs,
            (cursor + 1..=cursor + seqs.len() as u64).collect::<Vec<_>>()
        );
        cursor += seqs.len() as u64;
        assert_eq!(ok.digest.is_some(), cursor == head, "digest at {cursor}");
        pages += 1;
        if b.handle_response(SyncResponse::Ok(ok)).unwrap() == Next::Done {
            break;
        }
    }
    assert_eq!(cursor, head);
    assert!(pages >= 2, "{pages} pages");
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());

    // A new device of a large account starts from a snapshot (§11).
    let mut c = device(hooks(), 42);
    let rep = c.sync(&mut ts.transport(&tok)).unwrap();
    assert!(rep.done && rep.snapshots == 1, "{rep:?}");
    assert_eq!(c.confirmed_digest().unwrap(), a.confirmed_digest().unwrap());
    let info = |ts: &TestServer| ts.transport(&tok).snapshot_info().unwrap();
    let first = info(&ts);
    assert_eq!(first.seq, head);

    // Reused while the account has fewer than 1000 newer events.
    create(&mut a, "one-more", "x");
    sync_done(&mut a, &mut ts.transport(&tok));
    assert_eq!(info(&ts).hash, first.hash);
    // Then replaced by a snapshot at the head. The replaced file is still
    // served for a day (a device may be downloading it in ranges), then
    // maintenance deletes it.
    for i in 0..1000 {
        create(&mut a, &format!("t{i}"), "small");
    }
    sync_done(&mut a, &mut ts.transport(&tok));
    let second = info(&ts);
    assert_ne!(second.hash, first.hash);
    assert_eq!(second.seq, head + 1001);
    let file = |h: &[u8; 32]| {
        ts.http
            .get(format!("{}/v1/snapshot/{}", ts.url, hex(h)))
            .bearer_auth(&tok)
            .send()
            .unwrap()
    };
    assert_eq!(file(&first.hash).status(), 200);
    maintenance_at(&ts, now_ms() + 3600 * 1000);
    assert_eq!(
        file(&first.hash).status(),
        200,
        "deleted before a day passed"
    );
    maintenance_at(&ts, now_ms() + 25 * 3600 * 1000);
    assert_eq!(file(&first.hash).status(), 404);
    assert!(
        !ts.rt
            .block_on(
                ts.state
                    .objects()
                    .exists_async(&format!("snapshots/{}", hex(&first.hash)))
            )
            .unwrap()
    );
    let r = file(&second.hash);
    assert_eq!(r.status(), 200);
    assert_eq!(blake3_hash(&r.bytes().unwrap()), second.hash);
    // A new device installs the new one.
    let mut d = device(hooks(), 43);
    let rep = d.sync(&mut ts.transport(&tok)).unwrap();
    assert!(rep.done && rep.snapshots == 1, "{rep:?}");
    assert_eq!(d.confirmed_digest().unwrap(), a.confirmed_digest().unwrap());
}

#[test]
fn digest_repair_over_http_stays_in_the_account() {
    let ts = TestServer::start();
    let (alice, bob) = (ts.token("repair-alice"), ts.token("repair-bob"));
    let (mut a, mut b) = (device(hooks(), 44), device(hooks(), 45));
    for i in 0..20 {
        create(&mut a, &format!("a{i}"), "alice");
    }
    create(&mut b, "b0", "bob");
    sync_done(&mut a, &mut ts.transport(&alice));
    sync_done(&mut b, &mut ts.transport(&bob));
    // Drift from a bug (§9.1): lost tags and wrong bucket digests.
    for d in [&a, &b] {
        d.connection()
            .execute_batch("DELETE FROM c_tags; UPDATE c_digest SET digest = zeroblob(32);")
            .unwrap();
    }
    // The next sync sees the digest differ, gets the 256 bucket digests and
    // the items of the buckets that differ, and reports the repair (204).
    let rep = a.sync(&mut ts.transport(&alice)).unwrap();
    assert!(rep.done && rep.repairs == 1, "{rep:?}");
    for i in 0..20 {
        let r = a
            .record(&RecordKey::new(NOTE, format!("a{i}").as_str()))
            .unwrap()
            .unwrap();
        assert!(r.tags.contains("t"), "a{i}: {:?}", r.tags);
    }
    assert_eq!(a.check_local_view().unwrap(), None);
    // Bob's repair brings bob's records only.
    let rep = b.sync(&mut ts.transport(&bob)).unwrap();
    assert!(rep.done && rep.repairs == 1, "{rep:?}");
    assert!(
        b.record(&RecordKey::new(NOTE, "b0"))
            .unwrap()
            .unwrap()
            .tags
            .contains("t")
    );
    assert!(b.record(&RecordKey::new(NOTE, "a0")).unwrap().is_none());
    // Both agree with the server again: a fresh device of each account has
    // the same digest.
    let mut a2 = device(hooks(), 46);
    sync_done(&mut a2, &mut ts.transport(&alice));
    assert_eq!(
        a.confirmed_digest().unwrap(),
        a2.confirmed_digest().unwrap()
    );
    let mut b2 = device(hooks(), 47);
    sync_done(&mut b2, &mut ts.transport(&bob));
    assert_eq!(
        b.confirmed_digest().unwrap(),
        b2.confirmed_digest().unwrap()
    );
}

#[test]
fn a_staged_object_changed_during_commit_never_becomes_a_blob() {
    use std::sync::atomic::{AtomicBool, Ordering};
    // The presigned PUT URL stays valid during the commit. Another writer
    // alternates the right bytes and junk on it, so the hash check can see
    // the right bytes and a copy from the staging key the junk. Whatever
    // the timing, `blobs/{sha}` holds the right bytes or nothing (§10: a
    // wrong file never becomes available). On the old code, about one
    // commit in seven stored the junk.
    let ts = TestServer::start();
    let tok = ts.token("race");
    for i in 0..60u32 {
        let data: Vec<u8> = (0..256 * 1024u32)
            .map(|j| j.wrapping_mul(31).wrapping_add(i) as u8)
            .collect();
        let sha = sha256(&data);
        let r: MissingResponse = ts
            .call(
                &tok,
                "/v1/media/missing",
                &MissingRequest {
                    items: vec![(sha, data.len() as u64)],
                },
            )
            .unwrap();
        let MissingItem::Upload {
            staging_key,
            plan: UploadPlan::Single { url },
        } = &r.items[0].1
        else {
            panic!("{r:?}")
        };
        ts.http
            .put(url)
            .body(data.clone())
            .send()
            .unwrap()
            .error_for_status()
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let (url, stop, http, data) =
                (url.clone(), stop.clone(), ts.http.clone(), data.clone());
            std::thread::spawn(move || {
                let junk = vec![0x55u8; data.len()];
                for n in 0.. {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let _ = http
                        .put(&url)
                        .body(if n % 2 == 0 {
                            junk.clone()
                        } else {
                            data.clone()
                        })
                        .send();
                }
            })
        };
        std::thread::sleep(Duration::from_millis(5));
        let c: CommitResponse = ts
            .call(
                &tok,
                "/v1/media/commit",
                &CommitRequest {
                    staging_keys: vec![staging_key.clone()],
                },
            )
            .unwrap();
        stop.store(true, Ordering::SeqCst);
        writer.join().unwrap();
        let blob = ts
            .rt
            .block_on(
                ts.state
                    .objects()
                    .get_async(&format!("blobs/{}", hex(&sha))),
            )
            .unwrap();
        match (c.results[0].1, blob) {
            (CommitResult::Stored, Some(b)) => assert!(
                b == data,
                "round {i}: a wrong file became blob {}",
                hex(&sha)
            ),
            (CommitResult::HashMismatch, None) => {}
            (r, b) => panic!("round {i}: {r:?} with blob {:?}", b.map(|b| b.len())),
        }
    }
}

/// The server starts on an empty database, also with two instances at
/// once, and on a database of each older schema (the migrations up to k,
/// with an account in it): every one ends with the same schema, the
/// account is kept, and the server syncs on it.
#[test]
fn migrations_from_an_empty_database_and_every_older_schema() {
    use sqlx_core::migrate::Migrator;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let all = inza_server::db::migrator();
    let n = all.migrations.len();
    let schema = |db: &str| {
        psql(
            db,
            "SELECT string_agg(x, E'\\n' ORDER BY x) FROM (
               SELECT table_name || '.' || column_name || ' ' || data_type || ' '
                      || is_nullable || ' ' || coalesce(column_default, '') AS x
                 FROM information_schema.columns WHERE table_schema = 'public'
               UNION ALL SELECT indexdef FROM pg_indexes WHERE schemaname = 'public'
               UNION ALL SELECT conrelid::regclass || ' ' || pg_get_constraintdef(oid)
                 FROM pg_constraint WHERE connamespace = 'public'::regnamespace) s",
        )
    };
    let versions = |db: &str| {
        psql(
            db,
            "SELECT string_agg(version || ':' || success, ',' ORDER BY version) FROM _sqlx_migrations",
        )
    };
    let (empty, url) = new_database();
    rt.block_on(async {
        let (a, b) = tokio::join!(
            inza_server::db::connect(&url, 2),
            inza_server::db::connect(&url, 2)
        );
        a.unwrap();
        b.unwrap();
    });
    // (The dev issuer adds a table of its own when the server starts.)
    drop(TestServer::start_with(Options {
        db: Some((empty.clone(), url)),
        ..Options::default()
    }));
    let want = schema(&empty);
    assert!(want.contains("idempotency_created"), "{want}");
    let all_done = (1..=n)
        .map(|v| format!("{v}:true"))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(versions(&empty), all_done);

    for k in 1..n {
        let (db, url) = new_database();
        rt.block_on(async {
            let pool = sqlx_postgres::PgPool::connect(&url).await.unwrap();
            Migrator {
                migrations: all.migrations[..k].to_vec().into(),
                ..Migrator::DEFAULT
            }
            .run(&pool)
            .await
            .unwrap();
            pool.close().await;
        });
        psql(
            &db,
            "INSERT INTO accounts (account_id, jumps, created_at) VALUES ('old', '\\x80', 0)",
        );
        let ts = TestServer::start_with(Options {
            db: Some((db.clone(), url)),
            ..Options::default()
        });
        assert_eq!(schema(&db), want, "from schema {k}");
        assert_eq!(versions(&db), all_done, "from schema {k}");
        let tok = ts.token("old");
        let mut d = device(hooks(), 60 + k as u64);
        create(&mut d, "n", "after the migration");
        sync_done(&mut d, &mut ts.transport(&tok));
        assert_eq!(
            ts.psql("SELECT head_seq FROM accounts WHERE account_id = 'old'"),
            "1",
            "from schema {k}"
        );
    }
}

/// A record ID too long for a Postgres index entry (about 2.7 KB, after
/// compression): the insert failed, the request was HTTP 500, and every
/// retry of the device's batch failed the same way, so the device's later
/// events never synced. Now such an event is stored as rejected (§9.5),
/// and the next one applies.
#[test]
fn an_event_with_a_record_id_too_long_to_index_does_not_block_the_device() {
    let ts = TestServer::start();
    let tok = ts.token("long-id");
    let mut a = device(hooks(), 31);
    // Text that does not compress: 3 bytes per character, no repeats.
    let long: String = (0..2000u32)
        .map(|i| char::from_u32(0x4e00 + i.wrapping_mul(7919) % 20000).unwrap())
        .collect();
    assert!(long.len() > 4000);
    create(&mut a, &long, "front");
    create(&mut a, "short", "front");
    let mut t = ts.transport(&tok);
    sync_done(&mut a, &mut t);
    assert_eq!(a.rejections().unwrap().len(), 1, "{:?}", a.rejections());
    assert_eq!(
        ts.psql("SELECT count(*) FROM records WHERE account_id = 'long-id'"),
        "1"
    );
    // A review of such a card: the server cannot store it either.
    a.commit(
        vec![Body::Review {
            card: long.as_str().into(),
            grade: 3,
            duration_ms: 1,
            state_before: vec![],
            state_after: vec![],
        }],
        false,
    )
    .unwrap();
    create(&mut a, "after", "front");
    sync_done(&mut a, &mut t);
    assert_eq!(a.rejections().unwrap().len(), 2, "{:?}", a.rejections());
    assert_eq!(
        ts.psql("SELECT count(*) FROM records WHERE account_id = 'long-id'"),
        "2"
    );
}
