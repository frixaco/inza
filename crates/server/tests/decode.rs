//! Property tests of the request decoders (SYNC_DESIGN §14, fuzzing of
//! the CBOR decoder): any body, valid, truncated, mutated, spliced, or
//! random, CBOR or zstd, decodes to a message or to a 4xx response; it
//! never panics. Then the same bodies over HTTP: the server answers 4xx
//! or 200, never 5xx, and stays up.

mod common;

use axum::http::{HeaderMap, HeaderValue, header::CONTENT_TYPE};
use common::*;
use inza_server::app::decode_body;
use inza_sync::media::{CommitRequest, MissingRequest};
use inza_sync::protocol::{Message, RepairReport, SyncRequest};
use inza_sync::types::DeviceId;
use inza_sync::wire::{self, CONTENT_TYPE_CBOR, CONTENT_TYPE_CBOR_ZSTD};
use proptest::prelude::*;

fn sync_request(batch: Vec<Vec<u8>>, cursor: u64) -> SyncRequest {
    SyncRequest {
        protocol: inza_sync::protocol::PROTOCOL_VERSION,
        client_version: "t".into(),
        device_id: DeviceId([7; 16]),
        epoch: None,
        cursor,
        cursor_hash: [0; 32],
        batch,
        full_bodies: false,
        retired: Vec::new(),
    }
}

/// Valid bodies of each request type, CBOR (`raw`) or as sent.
fn seeds() -> Vec<Vec<u8>> {
    let mut d = device(inza_server::domain::hooks(), 1);
    d.commit(
        vec![inza_sync::event::Body::RecordCreate {
            key: inza_sync::types::RecordKey::new(inza_core::schema::DECK, "x"),
            fields: vec![(
                1,
                inza_sync::cbor::enc(ciborium::value::Value::Text("v".into())),
            )],
            tags: vec!["t".into()],
        }],
        false,
    )
    .unwrap();
    let real = d.build_request().unwrap();
    vec![
        real.to_cbor(),
        sync_request(vec![vec![0xa0]; 3], 5).to_cbor(),
        MissingRequest {
            items: vec![([1; 32], 10), ([2; 32], 0)],
        }
        .to_cbor(),
        CommitRequest {
            staging_keys: vec!["uploads/a/b".into()],
        }
        .to_cbor(),
        RepairReport {
            device_id: DeviceId([3; 16]),
            head: 9,
            buckets: vec![1, 2],
        }
        .to_cbor(),
    ]
}

#[derive(Debug, Clone)]
enum Mutation {
    Truncate(usize),
    Flip(usize, u8),
    Insert(usize, Vec<u8>),
    Delete(usize, usize),
}

fn mutate(mut b: Vec<u8>, ms: &[Mutation]) -> Vec<u8> {
    for m in ms {
        if b.is_empty() {
            break;
        }
        match m {
            Mutation::Truncate(i) => b.truncate(i % b.len()),
            Mutation::Flip(i, x) => {
                let n = b.len();
                b[i % n] ^= x | 1;
            }
            Mutation::Insert(i, x) => {
                let i = i % (b.len() + 1);
                b.splice(i..i, x.iter().copied());
            }
            Mutation::Delete(i, n) => {
                let i = i % b.len();
                let j = (i + n % 16).min(b.len());
                b.drain(i..j);
            }
        }
    }
    b
}

fn mutation() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        any::<usize>().prop_map(Mutation::Truncate),
        (any::<usize>(), any::<u8>()).prop_map(|(i, x)| Mutation::Flip(i, x)),
        (
            any::<usize>(),
            proptest::collection::vec(any::<u8>(), 1..12)
        )
            .prop_map(|(i, x)| Mutation::Insert(i, x)),
        (any::<usize>(), any::<usize>()).prop_map(|(i, n)| Mutation::Delete(i, n)),
    ]
}

/// A body as a client may send it: `(content type, bytes)`.
fn body() -> impl Strategy<Value = (bool, Vec<u8>)> {
    let seeds = seeds();
    let n = seeds.len();
    prop_oneof![
        // A mutated valid body, sent as CBOR or compressed.
        (
            0..n,
            proptest::collection::vec(mutation(), 0..4),
            any::<bool>()
        )
            .prop_map(move |(i, ms, zstd)| {
                let b = mutate(seeds[i].clone(), &ms);
                if zstd {
                    (true, zstd::encode_all(&b[..], 3).unwrap())
                } else {
                    (false, b)
                }
            }),
        // A valid zstd frame, then mutated (a broken or truncated frame).
        (0..n, proptest::collection::vec(mutation(), 1..3)).prop_map({
            let seeds = seeds_clone();
            move |(i, ms)| {
                (
                    true,
                    mutate(zstd::encode_all(&seeds[i][..], 3).unwrap(), &ms),
                )
            }
        }),
        // Random bytes.
        (
            any::<bool>(),
            proptest::collection::vec(any::<u8>(), 0..512)
        ),
    ]
}

fn seeds_clone() -> Vec<Vec<u8>> {
    seeds()
}

fn headers(zstd: bool) -> HeaderMap {
    let mut h = HeaderMap::new();
    let ct = if zstd {
        CONTENT_TYPE_CBOR_ZSTD
    } else {
        CONTENT_TYPE_CBOR
    };
    h.insert(CONTENT_TYPE, HeaderValue::from_static(ct));
    h
}

fn check<M: Message>(h: &HeaderMap, b: &[u8]) {
    if let Err(r) = decode_body::<M>(h, b) {
        let s = r.status().as_u16();
        assert!((400..500).contains(&s), "status {s}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 3000, ..ProptestConfig::default() })]

    #[test]
    fn decoders_never_panic((zstd, b) in body()) {
        let h = headers(zstd);
        check::<SyncRequest>(&h, &b);
        check::<MissingRequest>(&h, &b);
        check::<CommitRequest>(&h, &b);
        check::<RepairReport>(&h, &b);
        check::<inza_core::media::UrlsRequest>(&h, &b);
    }

    /// The decoder takes back what the encoder wrote (no false rejects).
    #[test]
    fn valid_requests_round_trip(
        batch in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..300), 0..20),
        cursor in any::<u64>(),
    ) {
        let r = sync_request(batch, cursor);
        let w = wire::encode(&r);
        let mut h = HeaderMap::new();
        h.insert(CONTENT_TYPE, HeaderValue::from_str(w.content_type).unwrap());
        let back: SyncRequest = decode_body(&h, &w.bytes).map_err(|r| r.status()).unwrap();
        prop_assert_eq!(back.batch, r.batch);
        prop_assert_eq!(back.cursor, cursor);
    }
}

/// The same bodies over HTTP to every route that decodes one, plus
/// random JSON-ish bodies to the API, and batches of mutated events
/// inside a valid request (the event decoder). Never a 5xx.
#[test]
fn mutated_bodies_over_http_get_4xx_never_5xx() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let ts = TestServer::start();
    let tok = ts.token("fuzz");
    let mut runner = TestRunner::deterministic();
    let strat = body();
    let paths = [
        "/v1/sync",
        "/v1/media/missing",
        "/v1/media/commit",
        "/v1/media/urls",
        "/v1/sync/buckets",
        "/v1/sync/repair",
    ];
    let send = |path: &str, ct: &str, b: Vec<u8>| {
        ts.http
            .post(format!("{}{path}", ts.url))
            .bearer_auth(&tok)
            .header("content-type", ct)
            .body(b)
            .send()
            .unwrap()
            .status()
            .as_u16()
    };
    for i in 0..600 {
        let (zstd, b) = strat.new_tree(&mut runner).unwrap().current();
        let ct = if zstd {
            CONTENT_TYPE_CBOR_ZSTD
        } else {
            CONTENT_TYPE_CBOR
        };
        let path = paths[i % paths.len()];
        let s = send(path, ct, b.clone());
        assert!(s < 500, "{path}: {s} for {b:02x?}");
    }
    // Mutated events in a well-formed request: stored as rejected or
    // refused with 4xx, never a 5xx.
    let mut d = device(inza_server::domain::hooks(), 2);
    let base = d.build_request().unwrap();
    let ev = {
        d.commit(
            vec![inza_sync::event::Body::RecordCreate {
                key: inza_sync::types::RecordKey::new(inza_core::schema::DECK, "e"),
                fields: vec![(
                    1,
                    inza_sync::cbor::enc(ciborium::value::Value::Text("v".into())),
                )],
                tags: vec![],
            }],
            false,
        )
        .unwrap();
        d.build_request().unwrap().batch[0].clone()
    };
    let ms = proptest::collection::vec(mutation(), 1..4);
    for _ in 0..300 {
        let m = ms.new_tree(&mut runner).unwrap().current();
        let req = SyncRequest {
            batch: vec![mutate(ev.clone(), &m)],
            ..base.clone()
        };
        let w = wire::encode(&req);
        let s = send("/v1/sync", w.content_type, w.bytes);
        assert!(s < 500, "event mutation {m:?}: {s}");
    }
    // JSON API: random and broken JSON.
    let json = proptest::collection::vec(
        prop_oneof![
            Just(b"{".to_vec()),
            Just(b"}".to_vec()),
            Just(b"[".to_vec()),
            Just(b"\"".to_vec()),
            Just(b"null".to_vec()),
            Just(b"1e999999".to_vec()),
            Just(b"\"deck\":".to_vec()),
            Just(b"\"idempotency_key\":\"k\",".to_vec()),
            Just(b"\\u0000".to_vec()),
            Just(vec![0xff, 0xfe]),
            proptest::collection::vec(any::<u8>(), 0..8),
        ],
        0..30,
    );
    for i in 0..300 {
        let b: Vec<u8> = json.new_tree(&mut runner).unwrap().current().concat();
        let path = [
            "/v1/api/tools/create_note",
            "/v1/api/ops/create_deck",
            "/v1/push/register",
        ][i % 3];
        let s = send(path, "application/json", b.clone());
        assert!(s < 500, "{path}: {s} for {:?}", String::from_utf8_lossy(&b));
    }
    // Deep nesting does not overflow the stack.
    for (path, b) in [
        ("/v1/sync", vec![0x81u8; 200_000]),
        ("/v1/api/tools/create_note", vec![b'['; 200_000]),
    ] {
        let ct = if path == "/v1/sync" {
            CONTENT_TYPE_CBOR
        } else {
            "application/json"
        };
        let s = send(path, ct, b);
        assert!(s < 500, "{path}: deep nesting gave {s}");
    }
    assert!(
        ts.http
            .get(format!("{}/healthz", ts.url))
            .send()
            .unwrap()
            .status()
            .is_success()
    );
}
