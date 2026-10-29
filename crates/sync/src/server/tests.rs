//! Unit tests of single protocol rules. The simulation covers their
//! combinations.

use std::sync::Arc;
use std::sync::atomic::AtomicI64;

use rusqlite::Connection;

use super::*;
use crate::check::CLOCK_GUARD_MS;
use crate::device::{Device, DeviceConfig, Next};
use crate::event::ScheduleOp;
use crate::hooks::{RejectValues, Schema};
use crate::outcome::{ConflictKind, OutcomeStatus};
use crate::sim::{CARD, DirectTransport, NOTE, TestEnv, server_record};
use crate::types::{RecordKey, Status};

const T0: i64 = 1_800_000_000_000;

fn hooks() -> Hooks {
    Hooks::new(Schema::new(CARD).with_type_field(NOTE, 0)).with_validator(RejectValues {
        bad: vec![b"bad".to_vec()],
    })
}

fn server() -> Server<MemServerStore> {
    let cfg = ServerConfig {
        snapshot_min_events: 0,
        ..ServerConfig::default()
    };
    Server::new(
        MemServerStore::new(CARD, Epoch::from_postgres(1, 1)),
        hooks(),
        cfg,
    )
}

fn acct() -> AccountId {
    AccountId("a".into())
}

fn device(seed: u64) -> Device {
    let clock = Arc::new(AtomicI64::new(T0));
    Device::open(
        Connection::open_in_memory().unwrap(),
        hooks(),
        DeviceConfig::default(),
        TestEnv::new(clock, seed),
    )
    .unwrap()
}

fn sync(d: &mut Device, s: &mut Server<MemServerStore>) {
    let mut t = DirectTransport {
        server: s,
        account: acct(),
        now: T0,
    };
    let r = d.sync(&mut t).unwrap();
    assert!(r.done, "{r:?}");
    assert_eq!(r.repairs, 0);
}

fn note() -> RecordKey {
    RecordKey::new(NOTE, "n1")
}

fn create(d: &mut Device) {
    d.commit(
        vec![Body::RecordCreate {
            key: note(),
            fields: vec![
                (0, b"basic".to_vec()),
                (1, b"front".to_vec()),
                (2, b"back".to_vec()),
            ],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
}

fn edit(d: &mut Device, f: u32, v: &[u8]) {
    let b = d.edit_body(&note(), vec![(f, v.to_vec())]).unwrap();
    d.commit(vec![b], false).unwrap();
}

#[test]
fn different_fields_merge_same_field_conflicts() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    create(&mut a);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    edit(&mut a, 1, b"A1");
    edit(&mut b, 2, b"B2");
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    let r = a.record(&note()).unwrap().unwrap();
    assert_eq!(r.value(1), Some(&b"A1"[..]));
    assert_eq!(r.value(2), Some(&b"B2"[..]));
    assert!(a.conflicts(true).unwrap().is_empty());

    // Same field, different values: first push wins, a conflict.
    edit(&mut a, 1, b"A");
    edit(&mut b, 1, b"B");
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    for d in [&a, &b] {
        assert_eq!(
            d.record(&note()).unwrap().unwrap().value(1),
            Some(&b"A"[..])
        );
        let c = d.conflicts(true).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].kind, ConflictKind::Field);
        assert_eq!(c[0].fields[0].proposed, b"B");
    }
    // Same field, same value: no conflict.
    edit(&mut a, 2, b"same");
    edit(&mut b, 2, b"same");
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    assert_eq!(b.conflicts(true).unwrap().len(), 1);

    // Resolve on B with B's value; A sees it closed.
    let cid = b.conflicts(true).unwrap()[0].id.clone();
    let body = b
        .resolve_body(&cid, vec![(1, b"B".to_vec())], false)
        .unwrap();
    b.commit(vec![body], false).unwrap();
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    assert!(a.conflicts(true).unwrap().is_empty());
    assert_eq!(
        a.record(&note()).unwrap().unwrap().value(1),
        Some(&b"B"[..])
    );
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
}

#[test]
fn note_type_change_makes_one_conflict() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    create(&mut a);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    edit(&mut a, 0, b"cloze");
    edit(&mut b, 2, b"other back");
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let c = b.conflicts(true).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].kind, ConflictKind::WholeRecord);
    assert_eq!(
        b.record(&note()).unwrap().unwrap().value(2),
        Some(&b"back"[..])
    );
}

#[test]
fn edit_without_type_base_cannot_skip_the_type_check() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    create(&mut a);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    edit(&mut a, 0, b"cloze");
    sync(&mut a, &mut s);
    let body = Body::RecordEdit {
        key: note(),
        type_base: None,
        fields: vec![crate::event::FieldChange {
            field: 2,
            base: b.record(&note()).unwrap().unwrap().fields[&2].version,
            value: b"other back".to_vec(),
        }],
    };
    b.commit(vec![body], false).unwrap();
    sync(&mut b, &mut s);
    assert_eq!(b.rejections().unwrap().len(), 1);
    let rec = server_record(&mut s, &acct(), &note()).unwrap();
    assert_eq!(rec.value(2), Some(&b"back"[..]));
}

#[test]
fn delete_vs_edit_and_restore() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    create(&mut a);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let del = a.delete_body(&note()).unwrap();
    a.commit(vec![del], false).unwrap();
    edit(&mut b, 1, b"edited");
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let r = b.record(&note()).unwrap().unwrap();
    assert_eq!(r.status, Status::Deleted);
    assert_eq!(
        r.value(1),
        Some(&b"front"[..]),
        "tombstone keeps the last contents"
    );
    let c = b.conflicts(true).unwrap();
    assert_eq!(c[0].kind, ConflictKind::EditOnDeleted);
    let body = b
        .resolve_body(&c[0].id, vec![(1, b"edited".to_vec())], true)
        .unwrap();
    b.commit(vec![body], false).unwrap();
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    let r = a.record(&note()).unwrap().unwrap();
    assert_eq!(r.status, Status::Live);
    assert_eq!(r.value(1), Some(&b"edited"[..]));

    // A delete with a stale base is a conflict, not a delete.
    edit(&mut a, 2, b"x");
    let stale = b.delete_body(&note()).unwrap();
    b.commit(vec![stale], false).unwrap();
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    assert_eq!(b.record(&note()).unwrap().unwrap().status, Status::Live);
    assert!(
        b.conflicts(true)
            .unwrap()
            .iter()
            .any(|c| c.kind == ConflictKind::StaleDelete)
    );
}

#[test]
fn rejected_event_is_stored_and_visible_and_does_not_block() {
    let mut s = server();
    let mut a = device(1);
    create(&mut a);
    edit(&mut a, 1, b"bad");
    edit(&mut a, 2, b"good");
    sync(&mut a, &mut s);
    let r = a.record(&note()).unwrap().unwrap();
    assert_eq!(
        r.value(1),
        Some(&b"front"[..]),
        "local view has the server's value"
    );
    assert_eq!(r.value(2), Some(&b"good"[..]));
    let rej = a.rejections().unwrap();
    assert_eq!(rej.len(), 1);
    assert!(matches!(
        &a.issues().unwrap()[0],
        crate::device::Issue::Rejected {
            own_event: Some(_),
            ..
        }
    ));
}

#[test]
fn retry_returns_original_outcome_and_clash_and_gap() {
    let mut s = server();
    let mut a = device(1);
    create(&mut a);
    edit(&mut a, 1, b"bad");
    let req = a.build_request().unwrap();
    let r1 = s.handle_sync(&acct(), &req, T0).unwrap();
    let r2 = s.handle_sync(&acct(), &req, T0).unwrap();
    let (SyncResponse::Ok(o1), SyncResponse::Ok(o2)) = (&r1, &r2) else {
        panic!()
    };
    assert_eq!(o1.results, o2.results);
    assert!(
        matches!(&o2.results[1].1, EventResult::Stored { outcome, .. } if outcome.rejection().is_some())
    );
    assert_eq!(s.store.events(&acct()).len(), 2);

    // Same ID, other bytes: device_id_clash.
    let mut clash = req.clone();
    let mut ev = Event::decode(&clash.batch[1]).unwrap();
    ev.device_time += 1;
    clash.batch = vec![clash.batch[0].clone(), ev.encode()];
    let SyncResponse::Ok(o) = s.handle_sync(&acct(), &clash, T0).unwrap() else {
        panic!()
    };
    assert_eq!(o.results[1].1, EventResult::DeviceIdClash);

    // A gap stops the batch.
    let mut gap = req.clone();
    ev.id.seq = 9;
    gap.batch = vec![ev.encode()];
    let SyncResponse::Ok(o) = s.handle_sync(&acct(), &gap, T0).unwrap() else {
        panic!()
    };
    assert_eq!(o.results, vec![(ev.id, EventResult::Gap)]);
}

#[test]
fn unknown_kind_is_unsupported_and_kept() {
    let mut s = server();
    s.cfg.supported.remove(&(Kind::TagsChange as u16, 1));
    let mut a = device(1);
    create(&mut a);
    a.commit(
        vec![Body::TagsChange {
            key: note(),
            add: vec!["x".into()],
            remove: vec![],
        }],
        false,
    )
    .unwrap();
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: T0,
    };
    let r = a.sync(&mut t).unwrap();
    assert!(r.backoff);
    assert_eq!(a.unacked().unwrap(), 1);
    assert!(a.record(&note()).unwrap().unwrap().tags.contains("x"));
    s.cfg = ServerConfig {
        snapshot_min_events: 0,
        ..ServerConfig::default()
    };
    sync(&mut a, &mut s);
    assert_eq!(a.unacked().unwrap(), 0);
}

#[test]
fn reviews_schedule_undo_and_deleted_card() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    let card = RecordKey::new(CARD, "c1");
    a.commit(
        vec![Body::RecordCreate {
            key: card.clone(),
            fields: vec![(0, b"x".to_vec())],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let del = b.delete_body(&card).unwrap();
    b.commit(vec![del], false).unwrap();
    let review = |state: &[u8]| Body::Review {
        card: card.id.clone(),
        grade: 3,
        duration_ms: 1000,
        state_before: vec![],
        state_after: state.to_vec(),
    };
    let ids = a.commit(vec![review(b"s1")], false).unwrap();
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let r = b.record(&card).unwrap().unwrap();
    assert_eq!(
        r.status,
        Status::Archived,
        "a review restores a deleted card as archived"
    );
    assert_eq!(
        b.card_state(&card.id).unwrap().unwrap().schedule,
        Some(b"s1".to_vec())
    );
    // Another device cannot undo A's review.
    b.commit(vec![Body::ReviewUndo { review: ids[0] }], false)
        .unwrap();
    sync(&mut b, &mut s);
    assert_eq!(b.rejections().unwrap().len(), 1);
    a.commit(vec![Body::ReviewUndo { review: ids[0] }], false)
        .unwrap();
    sync(&mut a, &mut s);
    assert_eq!(
        a.card_state(&card.id).unwrap(),
        None,
        "no live event: the card is new again"
    );
    a.commit(
        vec![Body::ScheduleSet {
            card: card.id.clone(),
            op: ScheduleOp::SetDueDate,
            state: b"due".to_vec(),
        }],
        false,
    )
    .unwrap();
    sync(&mut a, &mut s);
    assert_eq!(
        a.card_state(&card.id).unwrap().unwrap().schedule,
        Some(b"due".to_vec())
    );
}

#[test]
fn clock_guard() {
    let mut s = server();
    let out = s
        .write(
            &acct(),
            vec![Body::Review {
                card: "c".into(),
                grade: 1,
                duration_ms: 0,
                state_before: vec![],
                state_after: vec![],
            }],
            false,
            T0,
        )
        .unwrap();
    assert_eq!(out[0].1.device_time, None);
    let clock = Arc::new(AtomicI64::new(T0 + CLOCK_GUARD_MS + 1));
    let mut a2 = Device::open(
        Connection::open_in_memory().unwrap(),
        hooks(),
        DeviceConfig::default(),
        TestEnv::new(clock, 9),
    )
    .unwrap();
    a2.commit(
        vec![Body::Review {
            card: "c".into(),
            grade: 1,
            duration_ms: 0,
            state_before: vec![],
            state_after: vec![],
        }],
        false,
    )
    .unwrap();
    let req = a2.build_request().unwrap();
    let SyncResponse::Ok(o) = s.handle_sync(&acct(), &req, T0).unwrap() else {
        panic!()
    };
    let EventResult::Stored { outcome, .. } = &o.results[0].1 else {
        panic!()
    };
    assert_eq!(outcome.device_time, Some(T0));
}

#[test]
fn groups_apply_together_and_reject_together() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    let n2 = RecordKey::new(NOTE, "n2");
    a.commit(
        vec![
            Body::RecordCreate {
                key: note(),
                fields: vec![(0, b"basic".to_vec())],
                tags: vec![],
            },
            Body::RecordCreate {
                key: n2.clone(),
                fields: vec![(0, b"basic".to_vec())],
                tags: vec![],
            },
        ],
        true,
    )
    .unwrap();
    // Send only the first member.
    let mut req = a.build_request().unwrap();
    req.batch.truncate(1);
    let SyncResponse::Ok(o) = s.handle_sync(&acct(), &req, T0).unwrap() else {
        panic!()
    };
    let EventResult::Stored { outcome, .. } = &o.results[0].1 else {
        panic!()
    };
    assert_eq!(outcome.status, OutcomeStatus::Pending);
    sync(&mut b, &mut s);
    assert!(
        b.record(&note()).unwrap().is_none(),
        "never a half-applied group"
    );
    assert_eq!(b.pending_ids().unwrap().len(), 1);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    assert!(b.record(&note()).unwrap().is_some() && b.record(&n2).unwrap().is_some());

    // One invalid member rejects the whole group.
    a.commit(
        vec![
            Body::RecordCreate {
                key: RecordKey::new(NOTE, "n3"),
                fields: vec![(1, b"ok".to_vec())],
                tags: vec![],
            },
            Body::RecordCreate {
                key: RecordKey::new(NOTE, "n4"),
                fields: vec![(1, b"bad".to_vec())],
                tags: vec![],
            },
        ],
        true,
    )
    .unwrap();
    sync(&mut a, &mut s);
    assert!(a.record(&RecordKey::new(NOTE, "n3")).unwrap().is_none());
    assert_eq!(a.rejections().unwrap().len(), 2);
}

#[test]
fn server_restore_jumps_head_and_device_resends() {
    let mut s = server();
    let mut a = device(1);
    create(&mut a);
    sync(&mut a, &mut s);
    let backup = s.store.clone();
    edit(&mut a, 1, b"lost on server");
    sync(&mut a, &mut s);
    let head = s.store.account_row(&acct()).head_seq;
    // Restore to the backup on a new epoch.
    s.store = backup;
    s.store.set_epoch(Epoch::from_postgres(1, 2));
    s.clear_caches();
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: T0,
    };
    let r = a.sync(&mut t).unwrap();
    assert!(r.done && r.snapshots >= 1, "{r:?}");
    let row = s.store.account_row(&acct());
    assert!(row.head_seq > EPOCH_HEAD_JUMP && head < EPOCH_HEAD_JUMP);
    let rec = server_record(&mut s, &acct(), &note()).unwrap();
    assert_eq!(
        rec.value(1),
        Some(&b"lost on server"[..]),
        "the device re-sent the lost event"
    );
    assert_eq!(
        a.confirmed_digest().unwrap(),
        state_digest(&mut s.store.state(&acct())).unwrap()
    );
}

#[test]
fn copied_device_gets_a_new_id() {
    let mut s = server();
    let mut a = device(1);
    create(&mut a);
    sync(&mut a, &mut s);
    let bytes = a.export_db().unwrap();
    let clock = Arc::new(AtomicI64::new(T0));
    let mut b = Device::open(
        crate::device::import_db(&bytes).unwrap(),
        hooks(),
        DeviceConfig::default(),
        TestEnv::new(clock, 7),
    )
    .unwrap();
    edit(&mut a, 1, b"from a");
    edit(&mut b, 2, b"from b");
    sync(&mut a, &mut s);
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: T0,
    };
    let r = b.sync(&mut t).unwrap();
    assert_eq!(r.reidentified, 1);
    assert!(r.done);
    assert_ne!(a.device_id().unwrap(), b.device_id().unwrap());
    let rec = server_record(&mut s, &acct(), &note()).unwrap();
    assert_eq!(rec.value(1), Some(&b"from a"[..]));
    assert_eq!(rec.value(2), Some(&b"from b"[..]));
}

#[test]
fn new_device_installs_snapshot() {
    let mut s = server();
    s.cfg.snapshot_min_events = 1;
    let mut a = device(1);
    create(&mut a);
    sync(&mut a, &mut s);
    let mut b = device(2);
    edit_offline_create(&mut b);
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: T0,
    };
    let r = b.sync(&mut t).unwrap();
    assert_eq!(r.snapshots, 1);
    assert!(r.done);
    assert!(b.record(&note()).unwrap().is_some());
    assert!(
        b.record(&RecordKey::new(NOTE, "nb")).unwrap().is_some(),
        "outbox applied on top"
    );
    assert!(b.check_local_view().unwrap().is_none());
}

fn edit_offline_create(d: &mut Device) {
    d.commit(
        vec![Body::RecordCreate {
            key: RecordKey::new(NOTE, "nb"),
            fields: vec![(1, b"b".to_vec())],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
}

#[test]
fn stale_live_message_is_dropped() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    sync(&mut b, &mut s);
    create(&mut a);
    sync(&mut a, &mut s);
    let msg = s.live_message(&acct(), b.device_id().unwrap(), 5).unwrap();
    assert!(msg.is_none());
    let from = b.state().unwrap().cursor;
    let msg = s
        .live_message(&acct(), b.device_id().unwrap(), from)
        .unwrap()
        .unwrap();
    assert_eq!(b.handle_live(msg.clone()).unwrap(), Next::Done);
    assert!(b.record(&note()).unwrap().is_some());
    // The same message again does not apply: its from_cursor is old.
    assert_eq!(b.handle_live(msg).unwrap(), Next::Again);
}

#[test]
fn protocol_checks() {
    let mut s = server();
    let mut a = device(1);
    // §9.6: the current version and the one before it are accepted.
    let mut req = a.build_request().unwrap();
    req.protocol = PROTOCOL_VERSION - 1;
    assert!(s.handle_sync(&acct(), &req, T0).is_ok());
    req.protocol = PROTOCOL_VERSION + 1;
    assert_eq!(
        s.handle_sync(&acct(), &req, T0).unwrap_err().http_status(),
        400
    );
    s.cfg.rate_limit = Some(RateLimit {
        burst: 1.0,
        per_second: 1.0,
    });
    let req = a.build_request().unwrap();
    s.handle_sync(&acct(), &req, T0).unwrap();
    assert!(matches!(
        s.handle_sync(&acct(), &req, T0),
        Err(ServerError::TooManyRequests { .. })
    ));
    let mut bad = req.clone();
    bad.cursor = 3;
    s.cfg.rate_limit = None;
    assert!(matches!(
        s.handle_sync(&acct(), &bad, T0).unwrap(),
        SyncResponse::Reset(_)
    ));
    let big = Body::RecordCreate {
        key: note(),
        fields: vec![(1, vec![0; MAX_EVENT_BYTES])],
        tags: vec![],
    };
    assert!(a.commit(vec![big], false).is_err());
}

/// A record created and then changed before any sync: the later events name
/// the create by its event ID (a local-view version). The server must match
/// it, in one batch, across batches, and inside a group.
#[test]
fn unsent_create_then_change() {
    fn run(case: &str, group: bool, split: bool, change: &dyn Fn(&mut Device) -> Body) {
        let mut s = server();
        let mut a = device(1);
        let key = RecordKey::new(CARD, "c1");
        let create = Body::RecordCreate {
            key: key.clone(),
            fields: vec![(0, b"x".to_vec())],
            tags: vec!["t".into()],
        };
        if group {
            // The create and the change come from two separate operations,
            // each a group (two imports).
            a.commit(
                vec![
                    create,
                    Body::RecordCreate {
                        key: RecordKey::new(NOTE, "n9"),
                        fields: vec![],
                        tags: vec![],
                    },
                ],
                true,
            )
            .unwrap();
            let b = change(&mut a);
            a.commit(
                vec![
                    b,
                    Body::RecordCreate {
                        key: RecordKey::new(NOTE, "n8"),
                        fields: vec![],
                        tags: vec![],
                    },
                ],
                true,
            )
            .unwrap();
        } else {
            a.commit(vec![create], false).unwrap();
            let b = change(&mut a);
            a.commit(vec![b], false).unwrap();
        }
        if split {
            let mut req = a.build_request().unwrap();
            let n = if group { 2 } else { 1 };
            req.batch.truncate(n);
            s.handle_sync(&acct(), &req, T0).unwrap();
        }
        sync(&mut a, &mut s);
        assert!(
            a.conflicts(false).unwrap().is_empty(),
            "{case}: {:?}",
            a.conflicts(false).unwrap()
        );
        assert!(a.rejections().unwrap().is_empty(), "{case}");
        assert!(a.check_local_view().unwrap().is_none(), "{case}");
    }
    let key = RecordKey::new(CARD, "c1");
    let k = key.clone();
    let delete = move |d: &mut Device| d.delete_body(&k).unwrap();
    let k = key.clone();
    let edit = move |d: &mut Device| d.edit_body(&k, vec![(0, b"y".to_vec())]).unwrap();
    let k = key.clone();
    let archive = move |d: &mut Device| d.archive_body(&k).unwrap();
    for group in [false, true] {
        for split in [false, true] {
            run(
                &format!("delete group={group} split={split}"),
                group,
                split,
                &delete,
            );
            run(
                &format!("edit group={group} split={split}"),
                group,
                split,
                &edit,
            );
            run(
                &format!("archive group={group} split={split}"),
                group,
                split,
                &archive,
            );
        }
    }
    // A delete whose base was read before an earlier change in the same
    // commit is stale, as §6.3 says: callers that put several changes of one
    // record in one commit must take each base after the earlier ones.
    let mut s = server();
    let mut a = device(1);
    a.commit(
        vec![Body::RecordCreate {
            key: key.clone(),
            fields: vec![(0, b"x".to_vec())],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
    let del = a.delete_body(&key).unwrap();
    a.commit(
        vec![
            Body::TagsChange {
                key: key.clone(),
                add: vec!["u".into()],
                remove: vec![],
            },
            del,
        ],
        true,
    )
    .unwrap();
    sync(&mut a, &mut s);
    assert_eq!(
        a.conflicts(true).unwrap()[0].kind,
        ConflictKind::StaleDelete
    );
    // So is a delete with base 0 of a record that exists (what a caller gets
    // from a record loaded without versions).
    let mut s = server();
    let mut a = device(1);
    a.commit(
        vec![Body::RecordCreate {
            key: key.clone(),
            fields: vec![(0, b"x".to_vec())],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
    a.commit(
        vec![Body::RecordDelete {
            key: key.clone(),
            base: Version::ZERO,
        }],
        false,
    )
    .unwrap();
    sync(&mut a, &mut s);
    assert_eq!(
        a.conflicts(true).unwrap()[0].kind,
        ConflictKind::StaleDelete
    );
    assert_eq!(a.record(&key).unwrap().unwrap().status, Status::Live);
}

#[test]
fn protocol_bounds_do_not_overflow() {
    let mut s = server();
    let req = |protocol| SyncRequest {
        protocol,
        client_version: "test".into(),
        device_id: crate::event::test_device(1),
        epoch: None,
        cursor: 0,
        cursor_hash: [0; 32],
        batch: Vec::new(),
        full_bodies: false,
    };
    assert!(matches!(
        s.handle_sync(&acct(), &req(u32::MAX), T0),
        Err(ServerError::BadRequest(_))
    ));
    // The version before the current one is still served.
    assert!(!matches!(
        s.handle_sync(&acct(), &req(PROTOCOL_VERSION - 1), T0),
        Err(ServerError::UpgradeRequired)
    ));
    assert!(s.handle_sync(&acct(), &req(PROTOCOL_VERSION), T0).is_ok());
}

#[test]
fn huge_maps_are_refused_before_their_keys_are_compared() {
    use ciborium::value::Value;
    let map = |n: u64| {
        Value::Map(
            (0..n)
                .map(|k| (Value::Integer(k.into()), Value::Null))
                .collect(),
        )
    };
    assert!(crate::cbor::MapR::new(map(64)).is_ok());
    let start = std::time::Instant::now();
    assert!(crate::cbor::MapR::new(map(200_000)).is_err());
    assert!(start.elapsed() < std::time::Duration::from_millis(100));
}

#[test]
fn large_conflicting_group_can_be_pulled() {
    // 45 edits in one group, each in conflict on a 200 KB value that does
    // not compress. When outcomes held the values, the group's last event
    // alone was about 18 MB, over the 16 MiB limit of every response.
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    let key = |i: usize| RecordKey::new(NOTE, format!("g{i}"));
    for i in 0..45 {
        a.commit(
            vec![Body::RecordCreate {
                key: key(i),
                fields: vec![(0, b"basic".to_vec()), (1, b"front".to_vec())],
                tags: vec![],
            }],
            false,
        )
        .unwrap();
    }
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut noise = |n: usize| {
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect::<Vec<u8>>()
    };
    let edits: Vec<Body> = (0..45)
        .map(|i| b.edit_body(&key(i), vec![(1, noise(200_000))]).unwrap())
        .collect();
    for i in 0..45 {
        let e = a.edit_body(&key(i), vec![(1, b"from a".to_vec())]).unwrap();
        a.commit(vec![e], false).unwrap();
    }
    sync(&mut a, &mut s);
    b.commit(edits, true).unwrap();
    sync(&mut b, &mut s);
    assert_eq!(b.conflicts(true).unwrap().len(), 45);
    let mut c = device(3);
    sync(&mut c, &mut s);
    let open = c.conflicts(true).unwrap();
    assert_eq!(open.len(), 45);
    assert!(open.iter().all(|k| k.fields[0].proposed.len() == 200_000
        && k.fields[0].current.as_deref() == Some(&b"from a"[..])));
}
