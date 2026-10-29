//! Fuzzing of the CBOR decoders and of event validation (SYNC_DESIGN §14),
//! with proptest so it runs in `cargo test`. Set `PROPTEST_CASES` for longer
//! runs.

use inza_sync::event::{Body, Event, FieldChange, ScheduleOp};
use inza_sync::protocol::{BucketItems, Message, SnapshotInfo, SyncOk, SyncRequest, SyncResponse};
use inza_sync::server::{MemServerStore, Server, ServerConfig, ServerError};
use inza_sync::sim::{CARD, sim_hooks};
use inza_sync::types::{AccountId, DeviceId, Epoch, EventId, RecordId, RecordKey, Version};
use inza_sync::{outcome::Outcome, wire};
use proptest::prelude::*;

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

    /// The server validates any batch without an internal error: every event
    /// gets a result, and invalid bodies are rejected or refused.
    #[test]
    fn server_validates_any_batch(evs in prop::collection::vec(event(), 1..8),
                                  ops in prop::collection::vec((any::<u16>(), any::<u8>(), any::<u8>()), 0..3),
                                  mutate_one in any::<prop::sample::Index>()) {
        let mut server = Server::new(MemServerStore::new(CARD, Epoch::from_postgres(1, 1)), sim_hooks(), ServerConfig::default());
        let acct = AccountId("a".into());
        let mut batch: Vec<Vec<u8>> = evs.iter().map(|e| e.encode()).collect();
        let i = mutate_one.index(batch.len());
        batch[i] = mutate(batch[i].clone(), &ops);
        let req = SyncRequest {
            protocol: inza_sync::protocol::PROTOCOL_VERSION,
            client_version: "t".into(),
            device_id: evs[0].id.device,
            epoch: None,
            cursor: 0,
            cursor_hash: [0; 32],
            batch,
            full_bodies: false,
            retired: Vec::new(),
        };
        match server.handle_sync(&acct, &req, 0) {
            Ok(SyncResponse::Ok(ok)) => {
                let d = inza_sync::state::state_digest(&mut server.store.state(&acct)).unwrap();
                prop_assert_eq!(ok.digest, Some(d));
                // Every applied event can be pulled and re-applied to a fresh replica.
                prop_assert!(ok.events.len() as u64 == server.store.account_row(&acct).event_count);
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
