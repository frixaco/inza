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

    // One invalid member rejects the whole group, except a review in it:
    // a review is never rejected (§9.5).
    a.commit(
        vec![
            Body::RecordCreate {
                key: RecordKey::new(NOTE, "n3"),
                fields: vec![(1, b"ok".to_vec())],
                tags: vec![],
            },
            Body::Review {
                card: "c".into(),
                grade: 3,
                duration_ms: 0,
                state_before: vec![],
                state_after: b"s1".to_vec(),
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
    sync(&mut b, &mut s);
    for d in [&a, &b] {
        let ce = d.card_events(&"c".into()).unwrap();
        assert!(ce.len() == 1 && ce[0].live, "{ce:?}");
        assert_eq!(d.rejections().unwrap().len(), 2);
    }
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
    // commit takes that change as its base (Device::commit): a commit does
    // not conflict with itself.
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
    assert!(a.conflicts(true).unwrap().is_empty());
    assert_eq!(a.record(&key).unwrap().unwrap().status, Status::Deleted);
    // A delete with base 0 of a record that exists (what a caller gets
    // from a record loaded without versions) is stale.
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
        retired: Vec::new(),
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

fn device_at(seed: u64, clock: &Arc<AtomicI64>) -> Device {
    Device::open(
        Connection::open_in_memory().unwrap(),
        hooks(),
        DeviceConfig::default(),
        TestEnv::new(clock.clone(), seed),
    )
    .unwrap()
}

fn create_body(id: &str) -> Body {
    Body::RecordCreate {
        key: RecordKey::new(NOTE, id),
        fields: vec![(0, b"basic".to_vec())],
        tags: vec![],
    }
}

#[test]
fn events_only_under_own_or_retired_device_ids() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    create(&mut b);
    sync(&mut b, &mut s);
    a.commit(vec![create_body("x")], false).unwrap();
    let req = a.build_request().unwrap();
    let a_id = a.device_id().unwrap();
    let b_id = b.device_id().unwrap();
    let bad = |r: SResult<SyncResponse>| matches!(r, Err(ServerError::BadRequest(_)));

    // a's event, sent in a request of another device ID.
    let mut other = req.clone();
    other.device_id = b_id;
    assert!(bad(s.handle_sync(&acct(), &other, T0)));

    // An event under b's ID, in a request of a.
    let mut ev = Event::decode(&req.batch[0]).unwrap();
    ev.id = EventId::new(b_id, 2);
    let mut forged = req.clone();
    forged.batch = vec![ev.encode()];
    assert!(bad(s.handle_sync(&acct(), &forged, T0)));

    // The server device ID: never, as the request ID, a retired ID, or an
    // event ID.
    let sd = server_device_id(&acct());
    let mut as_server = req.clone();
    as_server.device_id = sd;
    assert!(bad(s.handle_sync(&acct(), &as_server, T0)));
    let mut retired_server = req.clone();
    retired_server.retired = vec![sd];
    assert!(bad(s.handle_sync(&acct(), &retired_server, T0)));
    ev.id = EventId::new(sd, 1);
    let mut server_ev = req.clone();
    server_ev.batch = vec![ev.encode()];
    server_ev.retired = vec![];
    assert!(bad(s.handle_sync(&acct(), &server_ev, T0)));
    assert_eq!(s.store.events(&acct()).len(), 1, "nothing was stored");

    // A retired ID that the request declares is allowed, and the response
    // has its high device_seq.
    let mut retired = req.clone();
    retired.retired = vec![b_id];
    let SyncResponse::Ok(o) = s.handle_sync(&acct(), &retired, T0).unwrap() else {
        panic!()
    };
    assert!(matches!(o.results[0].1, EventResult::Stored { .. }));
    assert_eq!(o.retired_high, vec![(b_id, 1)]);
    assert_eq!(o.device_high_seq, 1);
    assert_ne!(a_id, b_id);
}

/// §9.4 with a group: the server stored the first member of a's group
/// under the old ID, then another install took the next `device_seq`.
/// After the new ID, the group completes with the stored member and the
/// re-identified ones. Nothing stays pending and nothing applies twice.
#[test]
fn clash_inside_a_group_completes_the_group() {
    let mut s = server();
    let mut a = device(1);
    a.commit(
        vec![create_body("g1"), create_body("g2"), create_body("g3")],
        true,
    )
    .unwrap();
    let old = a.device_id().unwrap();
    let mut req = a.build_request().unwrap();
    req.batch.truncate(1);
    let resp = s.handle_sync(&acct(), &req, T0).unwrap();
    a.handle_response(resp).unwrap();
    assert_eq!(a.unacked().unwrap(), 2);

    // Another install with the same device ID stores a different seq 2.
    let mut other = Event::decode(&a.outbox().unwrap()[1].bytes).unwrap();
    other.group_id = None;
    other.group_end = false;
    other.body = create_body("other");
    let mut req2 = a.build_request().unwrap();
    req2.batch = vec![other.encode()];
    req2.cursor = 0;
    req2.cursor_hash = [0; 32];
    req2.epoch = None;
    s.handle_sync(&acct(), &req2, T0).unwrap();

    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: T0,
    };
    let r = a.sync(&mut t).unwrap();
    assert_eq!(r.reidentified, 1);
    assert!(r.done, "{r:?}");
    assert_ne!(a.device_id().unwrap(), old);

    let events = s.store.events(&acct());
    for e in events.iter().filter(|e| e.outcome.is_pending()) {
        let fin = events.iter().any(|x| {
            x.group_id == e.group_id
                && x.group_end
                && x.outcome.member(x.id.device, &e.id).is_some()
        });
        assert!(fin, "member {:?} has no final outcome", e.id);
    }
    assert!(a.pending_ids().unwrap().is_empty());
    assert!(a.rejections().unwrap().is_empty(), "{:?}", a.rejections());
    for id in ["g1", "g2", "g3", "other"] {
        assert!(
            server_record(&mut s, &acct(), &RecordKey::new(NOTE, id)).is_some(),
            "{id}"
        );
        assert!(
            a.record(&RecordKey::new(NOTE, id)).unwrap().is_some(),
            "{id}"
        );
    }
    assert_eq!(
        events.iter().filter(|e| e.id.device == old).count(),
        2,
        "the stored member keeps the old ID; it is not sent again"
    );
    assert_eq!(
        a.confirmed_digest().unwrap(),
        state_digest(&mut s.store.state(&acct())).unwrap()
    );
}

/// A member of a group that is already complete (two installs finished
/// the same group) is stored and rejected, not left pending.
#[test]
fn member_after_group_end_is_rejected() {
    let mut s = server();
    let mut a = device(1);
    a.commit(vec![create_body("g1"), create_body("g2")], true)
        .unwrap();
    let req = a.build_request().unwrap();
    s.handle_sync(&acct(), &req, T0).unwrap();
    let mut late = Event::decode(&req.batch[0]).unwrap();
    late.id.seq = 3;
    late.body = create_body("late");
    let mut req2 = req.clone();
    req2.batch = vec![late.encode()];
    let SyncResponse::Ok(o) = s.handle_sync(&acct(), &req2, T0).unwrap() else {
        panic!()
    };
    let EventResult::Stored { outcome, .. } = &o.results[0].1 else {
        panic!("{:?}", o.results)
    };
    assert!(outcome.rejection().is_some(), "{outcome:?}");
    let mut b = device(2);
    sync(&mut b, &mut s);
    assert!(b.pending_ids().unwrap().is_empty());
    assert_eq!(b.rejections().unwrap().len(), 1);
}

/// A transport that lowers the high `device_seq` the server reports for
/// retired IDs: a failover that kept the epoch and the event at the cursor
/// but lost events of an old device ID (§9.2, §9.3).
struct LostRetired<'a>(DirectTransport<'a>);

impl Transport for LostRetired<'_> {
    fn sync(&mut self, req: &SyncRequest) -> crate::Result<SyncResponse> {
        let mut r = self.0.sync(req)?;
        if let SyncResponse::Ok(ok) = &mut r {
            for (_, h) in &mut ok.retired_high {
                *h = 0;
            }
        }
        Ok(r)
    }
    fn snapshot_info(&mut self) -> crate::Result<SnapshotInfo> {
        self.0.snapshot_info()
    }
    fn snapshot_range(&mut self, hash: &Hash, offset: u64, len: u64) -> crate::Result<Vec<u8>> {
        self.0.snapshot_range(hash, offset, len)
    }
    fn bucket_digests(&mut self) -> crate::Result<BucketDigests> {
        self.0.bucket_digests()
    }
    fn bucket_items(&mut self, buckets: &[u8]) -> crate::Result<BucketItems> {
        self.0.bucket_items(buckets)
    }
    fn report_repair(&mut self, report: &RepairReport) -> crate::Result<()> {
        self.0.report_repair(report)
    }
}

use crate::device::Transport;

/// §9.3: an acked row of an old device ID goes only after a response
/// confirms the epoch and a high `device_seq` of that ID at least the
/// row's. Until then it is kept, and a lower high makes the device send it
/// again.
#[test]
fn retention_confirms_rows_of_old_device_ids() {
    let mut s = server();
    let clock = Arc::new(AtomicI64::new(T0));
    let mut a = device_at(1, &clock);
    create(&mut a);
    sync(&mut a, &mut s);
    let old = a.device_id().unwrap();
    a.reidentify(old).unwrap();
    assert_ne!(a.device_id().unwrap(), old);
    clock.fetch_add(31 * 24 * 3600 * 1000, std::sync::atomic::Ordering::Relaxed);
    let now = clock.load(std::sync::atomic::Ordering::Relaxed);
    let old_rows = |a: &Device| {
        a.outbox()
            .unwrap()
            .iter()
            .filter(|r| r.id.device == old)
            .count()
    };
    assert_eq!(old_rows(&a), 1);

    // The server says it lost the old ID's events: keep and send again.
    let mut t = LostRetired(DirectTransport {
        server: &mut s,
        account: acct(),
        now,
    });
    let req = a.build_request().unwrap();
    assert_eq!(req.retired, vec![old]);
    let resp = t.sync(&req).unwrap();
    assert_eq!(a.handle_response(resp).unwrap(), Next::Snapshot);
    assert_eq!(old_rows(&a), 1, "kept: not confirmed");
    assert_eq!(a.unacked().unwrap(), 1, "sent again");

    // A response that confirms the old ID's high seq lets the row go.
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now,
    };
    let r = a.sync(&mut t).unwrap();
    assert!(r.done, "{r:?}");
    clock.fetch_add(31 * 24 * 3600 * 1000, std::sync::atomic::Ordering::Relaxed);
    let now = clock.load(std::sync::atomic::Ordering::Relaxed);
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now,
    };
    a.sync(&mut t).unwrap();
    assert_eq!(old_rows(&a), 0);
    assert!(a.outbox().unwrap().is_empty());
}

/// Field values `m:` + 32 bytes reference that blob.
struct PrefixMedia;

impl crate::hooks::MediaRefs for PrefixMedia {
    fn refs(&self, _: crate::types::RecordType, _: u32, v: &[u8]) -> Vec<Hash> {
        match v.strip_prefix(b"m:") {
            Some(h) if h.len() == 32 => vec![h.try_into().unwrap()],
            _ => Vec::new(),
        }
    }
}

/// §10: a retained snapshot counts as a reference. When a rebuilt snapshot
/// drops the last reference, the 30-day delete delay starts at that time,
/// not at time 0 (a GC right after would delete the blob).
#[test]
fn snapshot_reference_starts_the_delete_delay_at_the_rebuild() {
    let mut s = Server::new(
        MemServerStore::new(CARD, Epoch::from_postgres(1, 1)),
        hooks().with_media(PrefixMedia),
        ServerConfig {
            snapshot_min_events: 0,
            snapshot_reuse_events: 1,
            ..ServerConfig::default()
        },
    );
    let blob = [7u8; 32];
    let mut media = b"m:".to_vec();
    media.extend_from_slice(&blob);
    let mut a = device(1);
    a.commit(
        vec![Body::RecordCreate {
            key: note(),
            fields: vec![(0, b"basic".to_vec()), (1, media)],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
    sync(&mut a, &mut s);
    let row = |s: &Server<MemServerStore>| s.store.media.blobs[&blob].clone();
    assert_eq!(row(&s).ref_count, 1);
    s.snapshot_info(&acct(), T0).unwrap();
    assert_eq!(row(&s).ref_count, 2, "the record and the snapshot");

    edit(&mut a, 1, b"no media");
    sync(&mut a, &mut s);
    assert_eq!(row(&s).ref_count, 1, "only the snapshot");

    let t1 = T0 + 3_600_000;
    s.snapshot_info(&acct(), t1).unwrap();
    let r = row(&s);
    assert_eq!(r.ref_count, 0);
    assert_eq!(r.zero_since, Some(t1));
    let mut idx = s.store.media.clone();
    use crate::media::MediaIndex;
    assert!(
        idx.unreferenced(t1 + 60_000 - 30 * 24 * 3600 * 1000)
            .unwrap()
            .is_empty(),
        "not deletable one minute later"
    );
}

/// §10: a snapshot that a log prune drops (its seq is below the new
/// horizon) is no longer retained, so its media references go too. Before
/// the fix the count stayed at 1 for ever and the blob was never deleted
/// (24-hour sim, seed 1880374838821170).
#[test]
fn a_pruned_snapshot_releases_its_media_references() {
    let mut s = Server::new(
        MemServerStore::new(CARD, Epoch::from_postgres(1, 1)),
        hooks().with_media(PrefixMedia),
        ServerConfig {
            snapshot_min_events: 0,
            ..ServerConfig::default()
        },
    );
    let blob = [9u8; 32];
    let mut media = b"m:".to_vec();
    media.extend_from_slice(&blob);
    let mut a = device(1);
    a.commit(
        vec![Body::RecordCreate {
            key: note(),
            fields: vec![(0, b"basic".to_vec()), (1, media)],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
    sync(&mut a, &mut s);
    s.snapshot_info(&acct(), T0).unwrap();
    edit(&mut a, 1, b"no media");
    sync(&mut a, &mut s);
    let count = |s: &Server<MemServerStore>| s.store.media.blobs[&blob].ref_count;
    assert_eq!(count(&s), 1, "only the snapshot");
    let later = T0 + s.cfg.log_retention_ms + 1;
    let horizon = s.prune_log(&acct(), later).unwrap();
    assert!(horizon > 1, "the prune passes the snapshot");
    assert!(s.snapshot_refs(&acct()).is_empty());
    assert_eq!(count(&s), 0);
    assert_eq!(s.store.media.blobs[&blob].zero_since, Some(later));
}

/// Every body of a commit is built from the state before it. A later body
/// on a record that an earlier body changed (edit then delete, edit then
/// edit, tags then delete) must not conflict with its own commit.
#[test]
fn bodies_of_one_commit_do_not_conflict_with_each_other() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    create(&mut a);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let r = a.record(&note()).unwrap().unwrap();
    let k = note();
    let hooks = hooks();
    let bodies = vec![
        crate::builder::edit(&hooks.schema, &k, &r, vec![(1, b"F1".to_vec())]),
        crate::builder::edit(&hooks.schema, &k, &r, vec![(1, b"F2".to_vec())]),
        Body::TagsChange {
            key: k.clone(),
            add: vec!["t".into()],
            remove: vec![],
        },
        crate::builder::delete(&k, &r),
    ];
    a.commit(bodies, true).unwrap();
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    for d in [&a, &b] {
        assert!(d.conflicts(true).unwrap().is_empty());
        let r = d.record(&k).unwrap().unwrap();
        assert_eq!(r.status, Status::Deleted);
        assert_eq!(r.value(1), Some(&b"F2"[..]));
    }
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
}

/// The 24-hour sim failure on c137f49 (seed 1880366741717988): a phone's
/// database is copied twice while it holds unsent events (two backup
/// restores, §9.4). One copy takes the event IDs on the server first; the
/// original and the other copy then both re-identify the same unsent
/// events under two new device IDs and send them. The server cannot see
/// that they are one change, so the second create of the record is a field
/// conflict. Nothing is lost or rejected, every replica converges, and the
/// conflict is visible everywhere.
#[test]
fn two_copies_with_the_same_unsent_events_converge() {
    let mut s = server();
    let mut a = device(1);
    sync(&mut a, &mut s);
    let copy = |a: &mut Device, seed: u64| {
        let bytes = a.export_db().unwrap();
        Device::open(
            crate::device::import_db(&bytes).unwrap(),
            hooks(),
            DeviceConfig::default(),
            TestEnv::new(Arc::new(AtomicI64::new(T0)), seed),
        )
        .unwrap()
    };
    let mut y = copy(&mut a, 7);
    let p = RecordKey::new(crate::sim::PRIVATE, "p1");
    a.commit(
        vec![Body::RecordCreate {
            key: p.clone(),
            fields: vec![(0, b"x".to_vec()), (1, b"created".to_vec())],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
    let b = a.edit_body(&p, vec![(1, b"edited".to_vec())]).unwrap();
    a.commit(vec![b], false).unwrap();
    let mut z = copy(&mut a, 8);
    create(&mut y);
    edit(&mut y, 1, b"y");
    sync(&mut y, &mut s);
    sync(&mut a, &mut s);
    sync(&mut z, &mut s);
    for d in [&mut a, &mut y, &mut z] {
        sync(d, &mut s);
    }
    let creates: Vec<_> = s
        .store
        .events(&acct())
        .into_iter()
        .filter(|e| {
            e.bytes.as_ref().is_some_and(|b| {
                matches!(Event::decode(b).unwrap().body,
                    Body::RecordCreate { ref key, .. } if *key == p)
            })
        })
        .collect();
    assert_eq!(creates.len(), 2, "both re-identified creates are stored");
    assert!(creates[0].outcome.conflicts.is_empty());
    assert_eq!(creates[1].outcome.conflicts[0].kind, ConflictKind::Field);
    let digest = a.confirmed_digest().unwrap();
    for d in [&a, &y, &z] {
        assert_eq!(d.confirmed_digest().unwrap(), digest);
        assert!(d.rejections().unwrap().is_empty());
        assert_eq!(d.conflicts(true).unwrap().len(), 1);
        assert_eq!(d.unacked().unwrap(), 0);
        assert_eq!(
            d.record(&p).unwrap().unwrap().value(1),
            Some(&b"edited"[..])
        );
    }
}
