//! Fuzzing of the CBOR decoders and of event validation (SYNC_DESIGN §14),
//! with proptest so it runs in `cargo test`. Set `PROPTEST_CASES` for longer
//! runs.

use std::sync::Arc;
use std::sync::atomic::AtomicI64;

use inza_sync::device::{Device, DeviceConfig, Next};
use inza_sync::event::{Body, Event, FieldChange, ScheduleOp};
use inza_sync::protocol::{
    BucketItems, EventResult, Message, SnapshotInfo, SyncOk, SyncRequest, SyncResponse,
};
use inza_sync::server::{MemServerStore, Server, ServerConfig, ServerError};
use inza_sync::sim::{CARD, TestEnv, sim_hooks};
use inza_sync::types::{AccountId, DeviceId, Epoch, EventId, RecordId, RecordKey, Version};
use inza_sync::{outcome::Outcome, wire};
use proptest::prelude::*;
use rusqlite::Connection;

fn device() -> impl Strategy<Value = DeviceId> {
    (0u8..3).prop_map(|n| {
        let mut b = [0u8; 16];
        b[0] = n;
        b[6] = 0x70;
        DeviceId(b)
    })
}

fn rid() -> impl Strategy<Value = RecordId> {
    prop::collection::vec(any::<u8>(), 0..6).prop_map(RecordId)
}

fn key() -> impl Strategy<Value = RecordKey> {
    (
        prop_oneof![Just(1u16), Just(2), Just(3), Just(0xFFFF), any::<u16>()],
        rid(),
    )
        .prop_map(|(t, id)| RecordKey { rtype: t, id })
}

fn version() -> impl Strategy<Value = Version> {
    prop_oneof![
        (0u64..20).prop_map(Version::Seq),
        (device(), 1u64..5).prop_map(|(d, s)| Version::Event(EventId::new(d, s)))
    ]
}

fn bytes() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..8)
}

fn changes() -> impl Strategy<Value = Vec<FieldChange>> {
    prop::collection::vec(
        (0u32..4, version(), bytes()).prop_map(|(field, base, value)| FieldChange {
            field,
            base,
            value,
        }),
        0..4,
    )
}

fn tags() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec("[a-c/]{0,3}", 0..3)
}

fn body() -> impl Strategy<Value = Body> {
    prop_oneof![
        (rid(), any::<u8>(), any::<u32>(), bytes(), bytes()).prop_map(
            |(card, grade, duration_ms, state_before, state_after)| {
                Body::Review {
                    card,
                    grade,
                    duration_ms,
                    state_before,
                    state_after,
                }
            }
        ),
        (device(), 0u64..5).prop_map(|(d, s)| Body::ReviewUndo {
            review: EventId::new(d, s)
        }),
        (rid(), 0u8..4, bytes()).prop_map(|(card, op, state)| Body::ScheduleSet {
            card,
            op: ScheduleOp::from_u8(op).unwrap(),
            state
        }),
        (rid(), rid()).prop_map(|(old, new)| Body::CardRemap { old, new }),
        prop::collection::vec(rid(), 0..3).prop_map(|cards| Body::ReviewHistoryDelete { cards }),
        (
            key(),
            prop::collection::vec((0u32..4, bytes()), 0..4),
            tags()
        )
            .prop_map(|(key, fields, tags)| Body::RecordCreate { key, fields, tags }),
        (key(), prop::option::of(version()), changes()).prop_map(|(key, type_base, fields)| {
            Body::RecordEdit {
                key,
                type_base,
                fields,
            }
        }),
        (key(), version()).prop_map(|(key, base)| Body::RecordDelete { key, base }),
        (key(), version()).prop_map(|(key, base)| Body::RecordArchive { key, base }),
        (key(), version()).prop_map(|(key, base)| Body::RecordRestore { key, base }),
        (key(), tags(), tags()).prop_map(|(key, add, remove)| Body::TagsChange {
            key,
            add,
            remove
        }),
        (rid(), changes(), any::<bool>()).prop_map(|(conflict, fields, restore)| {
            Body::ConflictResolve {
                conflict,
                fields,
                restore,
            }
        }),
        (rid(), bytes(), "[0-9.]{0,6}").prop_map(|(preset, params, fsrs_version)| {
            Body::FsrsParamsSet {
                preset,
                params,
                fsrs_version,
            }
        }),
    ]
}

fn event() -> impl Strategy<Value = Event> {
    (
        device(),
        1u64..6,
        any::<i64>(),
        prop::option::of(any::<[u8; 16]>()),
        any::<bool>(),
        body(),
    )
        .prop_map(|(d, s, t, g, end, body)| Event {
            id: EventId::new(d, s),
            kind_version: 1,
            device_time: t,
            group_id: g,
            group_end: g.is_some() && end,
            body,
        })
}

/// Flips, inserts, or removes bytes of valid CBOR.
fn mutate(mut b: Vec<u8>, ops: &[(u16, u8, u8)]) -> Vec<u8> {
    for (pos, val, op) in ops {
        if b.is_empty() {
            b.push(*val);
            continue;
        }
        let i = *pos as usize % b.len();
        match op % 3 {
            0 => b[i] ^= val | 1,
            1 => b.insert(i, *val),
            _ => {
                b.remove(i);
            }
        }
    }
    b
}

proptest! {
    #[test]
    fn event_roundtrip(ev in event()) {
        let b = ev.encode();
        prop_assert_eq!(Event::decode(&b).unwrap(), ev);
    }

    #[test]
    fn decoders_never_panic_on_random_bytes(b in prop::collection::vec(any::<u8>(), 0..300)) {
        let _ = Event::decode(&b);
        let _ = Event::decode_envelope(&b);
        let _ = Outcome::from_bytes(&b);
        let _ = SyncRequest::from_cbor(&b);
        let _ = SyncResponse::from_cbor(&b);
        let _ = SyncOk::from_cbor(&b);
        let _ = SnapshotInfo::from_cbor(&b);
        let _ = BucketItems::from_cbor(&b);
        let _ = wire::decode_bytes(wire::CONTENT_TYPE_CBOR_ZSTD, &b);
        let _ = inza_sync::snapshot::parse(&b, CARD);
    }

    #[test]
    fn decoders_never_panic_on_mutated_events(ev in event(), ops in prop::collection::vec((any::<u16>(), any::<u8>(), any::<u8>()), 1..4)) {
        let b = mutate(ev.encode(), &ops);
        if let Ok(e) = Event::decode(&b) {
            // Whatever decodes encodes back to something that decodes the same.
            prop_assert_eq!(Event::decode(&e.encode()).unwrap(), e);
        }
    }

    /// The server validates any batch without an internal error. The events
    /// are numbered `1..=n` under the request's device ID, so they pass the
    /// gap check and reach validation. Every event gets a result until the
    /// first that stops the batch (a mutated envelope), invalid bodies are
    /// rejected or refused, and the response's events applied on a fresh
    /// device give the server's digest.
    #[test]
    fn server_validates_any_batch(evs in prop::collection::vec(event(), 1..8),
                                  ops in prop::collection::vec((any::<u16>(), any::<u8>(), any::<u8>()), 0..3),
                                  mutate_one in any::<prop::sample::Index>()) {
        let mut server = Server::new(MemServerStore::new(CARD, Epoch::from_postgres(1, 1)), sim_hooks(), ServerConfig::default());
        let acct = AccountId("a".into());
        let dev = evs[0].id.device;
        let mut batch: Vec<Vec<u8>> = evs
            .iter()
            .enumerate()
            .map(|(i, e)| Event { id: EventId::new(dev, i as u64 + 1), ..e.clone() }.encode())
            .collect();
        let i = mutate_one.index(batch.len());
        batch[i] = mutate(batch[i].clone(), &ops);
        let n = batch.len();
        let req = SyncRequest {
            protocol: inza_sync::protocol::PROTOCOL_VERSION,
            client_version: "t".into(),
            device_id: dev,
            epoch: None,
            cursor: 0,
            cursor_hash: [0; 32],
            batch,
            full_bodies: true,
            retired: Vec::new(),
        };
        match server.handle_sync(&acct, &req, 0) {
            Ok(SyncResponse::Ok(mut ok)) => {
                let d = inza_sync::state::state_digest(&mut server.store.state(&acct)).unwrap();
                prop_assert_eq!(ok.digest, Some(d));
                // One result per event, in batch order, up to the first that
                // stops processing (§8.3 step 4).
                let stop = ok.results.iter().position(|(_, r)| !matches!(r, EventResult::Stored { .. }));
                match stop {
                    None => prop_assert_eq!(ok.results.len(), n),
                    Some(k) => prop_assert_eq!(k + 1, ok.results.len()),
                }
                for (k, (id, _)) in ok.results.iter().enumerate() {
                    prop_assert_eq!(*id, Event::decode_envelope(&req.batch[k]).unwrap().id);
                }
                prop_assert_eq!(ok.events.len() as u64, server.store.account_row(&acct).event_count);
                // The pulled events, applied on a fresh replica, give the
                // server's confirmed state.
                let mut fresh = Device::open(
                    Connection::open_in_memory().unwrap(),
                    sim_hooks(),
                    DeviceConfig::default(),
                    TestEnv::new(Arc::new(AtomicI64::new(0)), 1),
                )
                .unwrap();
                ok.results.clear();
                prop_assert_eq!(fresh.handle_response(SyncResponse::Ok(ok)).unwrap(), Next::Done);
                prop_assert_eq!(fresh.confirmed_digest().unwrap(), d);
            }
            Ok(other) => prop_assert!(false, "unexpected {:?}", other),
            Err(ServerError::BadRequest(_)) => {}
            Err(e) => prop_assert!(false, "server error {:?}", e),
        }
    }

    #[test]
    fn wire_roundtrip(b in prop::collection::vec(any::<u8>(), 0..2000)) {
        let w = wire::encode_bytes(b.clone());
        prop_assert_eq!(wire::decode_bytes(w.content_type, &w.bytes).unwrap(), b);
    }
}

/// A 16 MiB body of one-byte CBOR items compresses to about 500 bytes. A
/// request decoder refuses it before it builds a `Value` tree (which took
/// 670 MB and a second of CPU per request).
#[test]
fn request_item_bomb_is_refused_before_decoding() {
    use inza_sync::protocol::RepairReport;
    for item in [0x00u8, 0x80, 0xa0, 0xf6] {
        let n = wire::MAX_DECOMPRESSED_BYTES - 9;
        let mut b = vec![0x9b];
        b.extend_from_slice(&(n as u64).to_be_bytes());
        b.extend(std::iter::repeat_n(item, n));
        let z = wire::encode_bytes(b);
        assert!(z.bytes.len() < 4096);
        let e = wire::decode::<SyncRequest>(z.content_type, &z.bytes).unwrap_err();
        assert!(e.to_string().contains("items"), "{e}");
        let e = wire::decode::<RepairReport>(z.content_type, &z.bytes).unwrap_err();
        assert!(e.to_string().contains("items"), "{e}");
    }
    // The same inside a valid request: a map key whose value is the bomb.
    let mut b = vec![0xa2, 0x00, 0x01, 0x18, 0x63, 0x9a];
    let n = 1_000_000u32;
    b.extend_from_slice(&n.to_be_bytes());
    b.extend(std::iter::repeat_n(0u8, n as usize));
    assert!(SyncRequest::from_cbor(&b).is_err());
}

/// The item count check accepts every valid request, including one at the
/// limits of §8.6 (10 000 events, 1000 retired IDs), indefinite lengths,
/// and tags, and refuses truncated, deep, or malformed items without
/// panicking.
#[test]
fn request_item_check_accepts_valid_requests() {
    use inza_sync::cbor::check_items;
    let ev = Event {
        id: EventId::new(DeviceId([1; 16]), 1),
        kind_version: 1,
        device_time: 0,
        group_id: None,
        group_end: false,
        body: Body::ReviewUndo {
            review: EventId::new(DeviceId([1; 16]), 1),
        },
    }
    .encode();
    let req = SyncRequest {
        protocol: 1,
        client_version: "x".into(),
        device_id: DeviceId([1; 16]),
        epoch: Some(Epoch([2; 16])),
        cursor: 3,
        cursor_hash: [4; 32],
        batch: vec![ev; wire::MAX_BATCH_EVENTS],
        full_bodies: true,
        retired: vec![DeviceId([5; 16]); wire::MAX_RETIRED_IDS],
    };
    assert_eq!(SyncRequest::from_cbor(&req.to_cbor()).unwrap(), req);
    // Indefinite lengths and tags.
    for b in [
        &[0x9f, 0x01, 0x5f, 0x41, 0x00, 0xff, 0xff][..],
        &[0xbf, 0x00, 0xc2, 0x41, 0x01, 0xff],
        &[0x7f, 0x61, 0x61, 0xff],
        &[0xa0],
        &[0x80],
    ] {
        check_items(b, 100).unwrap();
    }
    // Truncated, unexpected break, invalid header, too deep, too many.
    for b in [
        &[][..],
        &[0x82, 0x00],
        &[0xff],
        &[0x9f, 0x00],
        &[0x1c],
        &[0x5b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0xbb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0x19, 0x01],
    ] {
        assert!(check_items(b, 100).is_err(), "{b:?}");
    }
    assert!(
        check_items(
            &[0x81; 200].iter().copied().chain([0]).collect::<Vec<_>>(),
            1000
        )
        .is_err()
    );
    assert!(check_items(&[0x83, 0, 0, 0], 3).is_err());
    check_items(&[0x83, 0, 0, 0], 4).unwrap();
}
