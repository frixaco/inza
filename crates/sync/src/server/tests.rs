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
use crate::types::{RecordId, RecordKey, Status};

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
    let (mut a, mut b) = (device(1), device(2));
    create(&mut a);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    edit(&mut b, 1, b"B");
    sync(&mut b, &mut s);
    // a's first event conflicts with b's edit; its second is rejected.
    edit(&mut a, 1, b"A");
    edit(&mut a, 2, b"bad");
    let req = a.build_request().unwrap();
    assert_eq!(req.batch.len(), 2);
    let SyncResponse::Ok(o1) = s.handle_sync(&acct(), &req, T0).unwrap() else {
        panic!()
    };
    let EventResult::Stored { seq: seq1, outcome } = &o1.results[0].1 else {
        panic!("{:?}", o1.results)
    };
    assert_eq!(outcome.conflicts.len(), 1, "{outcome:?}");
    assert!(
        matches!(&o1.results[1].1, EventResult::Stored { outcome, .. } if outcome.rejection().is_some())
    );
    // Another device edits the same field before the retry: the retry
    // still gets the original outcome, not a new decision (§8.2).
    sync(&mut b, &mut s);
    edit(&mut b, 1, b"B2");
    sync(&mut b, &mut s);
    let head = s.store.account_row(&acct()).head_seq;
    let digest = state_digest(&mut s.store.state(&acct())).unwrap();
    let stored = s.store.events(&acct()).len();
    let SyncResponse::Ok(o2) = s.handle_sync(&acct(), &req, T0).unwrap() else {
        panic!()
    };
    assert_eq!(o1.results, o2.results);
    let EventResult::Stored { seq: seq2, .. } = &o2.results[0].1 else {
        panic!()
    };
    assert_eq!(seq1, seq2);
    assert_eq!(s.store.account_row(&acct()).head_seq, head);
    assert_eq!(state_digest(&mut s.store.state(&acct())).unwrap(), digest);
    assert_eq!(s.store.events(&acct()).len(), stored);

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

/// §8.3, §9.6: an event of a kind that the server does not know stops the
/// batch with `unsupported`. It does not use its `device_seq`, and the
/// events after it are not processed. The device keeps both and sends them
/// again after the server learns the kind.
#[test]
fn unknown_kind_is_unsupported_and_kept() {
    let mut s = server();
    s.cfg.supported.remove(&(Kind::TagsChange as u16, 1));
    let mut a = device(1);
    create(&mut a);
    sync(&mut a, &mut s);
    let tag = a
        .commit(
            vec![Body::TagsChange {
                key: note(),
                add: vec!["x".into()],
                remove: vec![],
            }],
            false,
        )
        .unwrap()[0];
    let e = a.edit_body(&note(), vec![(1, b"after".to_vec())]).unwrap();
    let after = a.commit(vec![e], false).unwrap()[0];
    let stored = s.store.events(&acct()).len();
    let req = a.build_request().unwrap();
    assert_eq!(req.batch.len(), 2);
    let resp = s.handle_sync(&acct(), &req, T0).unwrap();
    let SyncResponse::Ok(o) = &resp else { panic!() };
    assert_eq!(o.results, vec![(tag, EventResult::Unsupported)]);
    assert_eq!(
        o.device_high_seq, 1,
        "the unsupported event used no device_seq"
    );
    assert_eq!(s.store.events(&acct()).len(), stored, "nothing was stored");
    assert_eq!(a.handle_response(resp).unwrap(), Next::Backoff);
    assert_eq!(a.unacked().unwrap(), 2);
    let r = a.record(&note()).unwrap().unwrap();
    assert!(r.tags.contains("x"));
    assert_eq!(r.value(1), Some(&b"after"[..]));
    s.cfg = ServerConfig {
        snapshot_min_events: 0,
        ..ServerConfig::default()
    };
    sync(&mut a, &mut s);
    assert_eq!(a.unacked().unwrap(), 0);
    let seq = |id: &EventId| s.store.event_by_id(&acct(), id).unwrap().seq;
    assert_eq!(seq(&after), seq(&tag) + 1);
    let rec = server_record(&mut s, &acct(), &note()).unwrap();
    assert!(rec.tags.contains("x"));
    assert_eq!(rec.value(1), Some(&b"after"[..]));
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

/// §7: a `device_time` more than 5 minutes after the server time is set to
/// the server time in the outcome; the stored event keeps its bytes, with
/// the original `device_time`.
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
    for (seed, ahead, want) in [
        (9, CLOCK_GUARD_MS, None),
        (10, CLOCK_GUARD_MS + 1, Some(T0)),
        (11, 3_600_000, Some(T0)),
    ] {
        let clock = Arc::new(AtomicI64::new(T0 + ahead));
        let mut d = device_at(seed, &clock);
        let id = d
            .commit(
                vec![Body::Review {
                    card: "c".into(),
                    grade: 1,
                    duration_ms: 0,
                    state_before: vec![],
                    state_after: vec![],
                }],
                false,
            )
            .unwrap()[0];
        let req = d.build_request().unwrap();
        let SyncResponse::Ok(o) = s.handle_sync(&acct(), &req, T0).unwrap() else {
            panic!()
        };
        let EventResult::Stored { outcome, .. } = &o.results[0].1 else {
            panic!()
        };
        assert_eq!(outcome.device_time, want, "{ahead} ms ahead");
        let e = s.store.event_by_id(&acct(), &id).unwrap();
        assert_eq!(e.bytes.as_deref(), Some(&req.batch[0][..]));
        assert_eq!(
            Event::decode_envelope(&req.batch[0]).unwrap().device_time,
            T0 + ahead,
            "the original device_time is kept"
        );
        assert_eq!(e.device_time, T0 + ahead);
        d.handle_response(SyncResponse::Ok(o)).unwrap();
        let ce = d.card_events(&"c".into()).unwrap();
        let mine = ce.iter().find(|c| c.id == id).unwrap();
        assert_eq!(
            mine.time,
            want.unwrap_or(T0 + ahead),
            "replicas use the guarded time"
        );
    }
}

/// §7: the clock guard compares a group member's `device_time` with its
/// own `server_time`, the time the server stored it, also when the group
/// completes in a later request.
#[test]
fn clock_guard_of_a_group_member_uses_its_own_server_time() {
    let mut s = server();
    let ahead = CLOCK_GUARD_MS + 60_000;
    let clock = Arc::new(AtomicI64::new(T0 + ahead));
    let mut d = device_at(3, &clock);
    let ids = d
        .commit(
            vec![
                Body::Review {
                    card: "c".into(),
                    grade: 1,
                    duration_ms: 0,
                    state_before: vec![],
                    state_after: vec![],
                },
                Body::RecordCreate {
                    key: RecordKey::new(NOTE, "n1"),
                    fields: vec![(1, b"x".to_vec())],
                    tags: vec![],
                },
            ],
            true,
        )
        .unwrap();
    let req = d.build_request().unwrap();
    assert_eq!(req.batch.len(), 2);
    // The first member arrives alone at T0; the group ends 10 minutes
    // later, when the device's clock is no longer ahead.
    let mut first = req.clone();
    first.batch.truncate(1);
    s.handle_sync(&acct(), &first, T0).unwrap();
    let SyncResponse::Ok(o) = s.handle_sync(&acct(), &req, T0 + 600_000).unwrap() else {
        panic!()
    };
    let EventResult::Stored { outcome: end, .. } = &o.results[1].1 else {
        panic!()
    };
    let member = end
        .group
        .iter()
        .find(|g| g.id(ids[1].device) == ids[0])
        .unwrap();
    assert_eq!(member.outcome.device_time, Some(T0), "stored at T0");
    assert_eq!(end.device_time, None, "stored at T0 + 10 min");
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
    s.limiter = RateLimiter::new(1.0, 1.0);
    let req = a.build_request().unwrap();
    s.handle_sync(&acct(), &req, T0).unwrap();
    assert!(matches!(
        s.handle_sync(&acct(), &req, T0),
        Err(ServerError::TooManyRequests { .. })
    ));
    s.limiter = RateLimiter::new(0.0, 0.0);
    // A protocol number at the top of its range does not overflow.
    let mut top = req.clone();
    top.protocol = u32::MAX;
    assert!(matches!(
        s.handle_sync(&acct(), &top, T0),
        Err(ServerError::BadRequest(_))
    ));
    // §8.3 step 3 and §9.2: the cursor checks.
    let reason = |s: &mut Server<MemServerStore>, req: &SyncRequest| match s
        .handle_sync(&acct(), req, T0)
        .unwrap()
    {
        SyncResponse::Reset(r) => Some(r.reason),
        _ => None,
    };
    create(&mut a);
    sync(&mut a, &mut s);
    let req = a.build_request().unwrap();
    assert!(req.cursor >= 1);
    assert_eq!(reason(&mut s, &req), None);
    let mut ahead = req.clone();
    ahead.cursor = req.cursor + 1;
    assert_eq!(reason(&mut s, &ahead), Some(ResetReason::CursorAhead));
    // The real cursor with a wrong hash: the reset comes from the hash.
    let mut wrong = req.clone();
    wrong.cursor_hash = [9; 32];
    assert_eq!(reason(&mut s, &wrong), Some(ResetReason::CursorHash));
    // A failover that keeps the epoch: the seq at the device's cursor now
    // holds another event.
    let backup = s.store.clone();
    edit(&mut a, 1, b"lost");
    sync(&mut a, &mut s);
    let req = a.build_request().unwrap();
    s.store = backup;
    s.clear_caches();
    s.write(&acct(), vec![create_body("other")], false, T0)
        .unwrap();
    assert_eq!(s.store.account_row(&acct()).head_seq, req.cursor);
    assert_eq!(reason(&mut s, &req), Some(ResetReason::CursorHash));
    let big = Body::RecordCreate {
        key: note(),
        fields: vec![(1, vec![0; MAX_EVENT_BYTES])],
        tags: vec![],
    };
    assert!(a.commit(vec![big], false).is_err());
}

/// A server write whose `finish` step refuses leaves nothing: no event and
/// no `seq`. The next write takes the same event ID and `seq`.
#[test]
fn a_server_write_that_finish_refuses_rolls_back() {
    let mut s = server();
    let r = s
        .write_with(&acct(), vec![create_body("x")], false, T0, |tx, out| {
            assert_eq!(out.len(), 1);
            assert!(tx.account()?.head_seq >= 1);
            Ok(Err::<(), _>("refused"))
        })
        .unwrap();
    assert_eq!(r, Err("refused"));
    assert_eq!(s.store.account_row(&acct()).head_seq, 0);
    assert!(s.store.events(&acct()).is_empty());
    let dev = server_device_id(&acct());
    let (out, head) = s
        .write_with(&acct(), vec![create_body("x")], false, T0, |tx, _| {
            Ok(Ok::<_, ()>(tx.account()?.head_seq))
        })
        .unwrap()
        .unwrap();
    assert_eq!((out[0].0, head), (EventId::new(dev, 1), 1));
    assert_eq!(s.store.events(&acct()).len(), 1);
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
    assert!(crate::cbor::MapR::new(map(200_000)).is_err());
}

#[test]
fn large_conflicting_group_can_be_pulled() {
    // Edits in one group, each in conflict on a 500 KB value that does not
    // compress. When outcomes held the values (about twice the value per
    // member: 45 members of 200 KB made 18 MB), the group's last event
    // alone was over the 16 MiB limit of every response. 18 members of
    // 500 KB (the largest value that fits a 512 KiB event) make the same
    // 18 MB with the fewest members.
    const N: usize = 18;
    const VALUE: usize = 500_000;
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    let key = |i: usize| RecordKey::new(NOTE, format!("g{i}"));
    for i in 0..N {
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
    let edits: Vec<Body> = (0..N)
        .map(|i| b.edit_body(&key(i), vec![(1, noise(VALUE))]).unwrap())
        .collect();
    for i in 0..N {
        let e = a.edit_body(&key(i), vec![(1, b"from a".to_vec())]).unwrap();
        a.commit(vec![e], false).unwrap();
    }
    sync(&mut a, &mut s);
    b.commit(edits, true).unwrap();
    sync(&mut b, &mut s);
    assert_eq!(b.conflicts(true).unwrap().len(), N);
    let mut c = device(3);
    sync(&mut c, &mut s);
    let open = c.conflicts(true).unwrap();
    assert_eq!(open.len(), N);
    assert!(open.iter().all(|k| k.fields[0].proposed.len() == VALUE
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

fn copy_device(d: &mut Device, seed: u64) -> Device {
    let bytes = d.export_db().unwrap();
    Device::open(
        crate::device::import_db(&bytes).unwrap(),
        hooks(),
        DeviceConfig::default(),
        TestEnv::new(Arc::new(AtomicI64::new(T0)), seed),
    )
    .unwrap()
}

fn server_digest(s: &mut Server<MemServerStore>) -> Digest {
    state_digest(&mut s.store.state(&acct())).unwrap()
}

/// §9.1: a confirmed field that drifted (a bug) is found by the digest
/// compare with an unsent edit in the outbox, and the bucket is repaired
/// from the server. The device reports the repair.
#[test]
fn digest_repair_replaces_a_drifted_bucket() {
    let mut s = server();
    let mut a = device(1);
    create(&mut a);
    sync(&mut a, &mut s);
    let key = note();
    // The drift: one confirmed value changes, and the stored bucket digest
    // matches the drifted items (a bug that kept the digest consistent).
    a.connection()
        .execute(
            "UPDATE c_fields SET value=?1 WHERE rtype=?2 AND id=?3 AND field=1",
            rusqlite::params![b"drifted".to_vec(), key.rtype, key.id.0.clone()],
        )
        .unwrap();
    let bucket = key.bucket();
    let d = a.confirmed_dump().unwrap().digests(CARD)[bucket as usize];
    a.connection()
        .execute(
            "INSERT OR REPLACE INTO c_digest(bucket, digest) VALUES (?1, ?2)",
            rusqlite::params![bucket, d.0.to_vec()],
        )
        .unwrap();
    assert_eq!(a.check_digest().unwrap(), None);
    assert_ne!(a.confirmed_digest().unwrap(), server_digest(&mut s));
    edit(&mut a, 2, b"unsent");
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: T0,
    };
    let r = a.sync(&mut t).unwrap();
    assert!(r.done, "{r:?}");
    assert_eq!(r.repairs, 1, "{r:?}");
    assert_eq!(a.confirmed_digest().unwrap(), server_digest(&mut s));
    assert_eq!(a.check_digest().unwrap(), None);
    assert_eq!(a.check_local_view().unwrap(), None);
    let c = a.confirmed_record(&key).unwrap().unwrap();
    assert_eq!(c.value(1), Some(&b"front"[..]));
    assert_eq!(c.value(2), Some(&b"unsent"[..]));
    assert_eq!(
        a.record(&key).unwrap().unwrap().value(1),
        Some(&b"front"[..])
    );
    assert_eq!(s.repairs.len(), 1);
    assert_eq!(s.repairs[0].1.buckets, vec![bucket]);
    assert_eq!(s.repairs[0].1.device_id, a.device_id().unwrap());
}

/// §9.1: the digest covers field values, tags, statuses (tombstones),
/// conflicts, and review events. A review counts in the bucket of its card.
/// The account digest is the sum of the 256 bucket digests.
#[test]
fn digest_covers_every_kind_of_item() {
    fn step(s: &mut Server<MemServerStore>, last: &mut Digest, what: &str, b: Body) -> Outcome {
        let out = s.write(&acct(), vec![b], false, T0).unwrap().remove(0).1;
        assert_eq!(out.rejection(), None, "{what}");
        let d = server_digest(s);
        assert_ne!(d, *last, "{what} does not change the digest");
        *last = d;
        out
    }
    let mut s = server();
    let schema = hooks().schema;
    let key = note();
    let mut last = server_digest(&mut s);
    step(
        &mut s,
        &mut last,
        "a create",
        Body::RecordCreate {
            key: key.clone(),
            fields: vec![(0, b"basic".to_vec()), (1, b"front".to_vec())],
            tags: vec![],
        },
    );
    let rec0 = server_record(&mut s, &acct(), &key).unwrap();
    step(
        &mut s,
        &mut last,
        "a field value",
        crate::builder::edit(&schema, &key, &rec0, vec![(1, b"F".to_vec())]),
    );
    step(
        &mut s,
        &mut last,
        "a tag",
        Body::TagsChange {
            key: key.clone(),
            add: vec!["t".into()],
            remove: vec![],
        },
    );
    // A stale edit: only a conflict record is added.
    let before = server_record(&mut s, &acct(), &key).unwrap();
    let out = step(
        &mut s,
        &mut last,
        "a conflict",
        crate::builder::edit(&schema, &key, &rec0, vec![(1, b"G".to_vec())]),
    );
    assert_eq!(out.conflicts.len(), 1);
    assert_eq!(server_record(&mut s, &acct(), &key).unwrap(), before);
    let rec = server_record(&mut s, &acct(), &key).unwrap();
    let out = step(
        &mut s,
        &mut last,
        "a tombstone",
        crate::builder::delete(&key, &rec),
    );
    assert_eq!(out.status_change, Some(Status::Deleted));
    let buckets = |s: &mut Server<MemServerStore>| s.bucket_digests(&acct()).unwrap().digests;
    let before = buckets(&mut s);
    step(
        &mut s,
        &mut last,
        "a review",
        Body::Review {
            card: "c9".into(),
            grade: 3,
            duration_ms: 1,
            state_before: vec![],
            state_after: vec![],
        },
    );
    let after = buckets(&mut s);
    let changed: Vec<usize> = (0..256).filter(|b| before[*b] != after[*b]).collect();
    assert_eq!(
        changed,
        vec![crate::digest::card_bucket(CARD, b"c9") as usize],
        "a review counts in the bucket of its card"
    );
    assert_eq!(Digest::sum(&after), server_digest(&mut s));
    assert_ne!(Digest::sum(&after), Digest::ZERO);
}

/// §9.4, second clash rule: a copy whose outbox is empty learns of the
/// clash from `device_high_seq` ≥ its `next_device_seq`, and takes a new
/// device ID before it commits anything.
#[test]
fn copy_with_an_empty_outbox_takes_a_new_id_before_its_first_commit() {
    let mut s = server();
    let mut a = device(1);
    create(&mut a);
    sync(&mut a, &mut s);
    assert_eq!(a.unacked().unwrap(), 0);
    let mut b = copy_device(&mut a, 7);
    let old = b.device_id().unwrap();
    edit(&mut a, 1, b"from a");
    sync(&mut a, &mut s);
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: T0,
    };
    let r = b.sync(&mut t).unwrap();
    assert!(r.done, "{r:?}");
    assert_eq!(r.reidentified, 1, "{r:?}");
    let new = b.device_id().unwrap();
    assert_ne!(new, old);
    assert_eq!(b.state().unwrap().next_device_seq, 1);
    let e = b.edit_body(&note(), vec![(2, b"from b".to_vec())]).unwrap();
    let id = b.commit(vec![e], false).unwrap()[0];
    assert_eq!(id, EventId::new(new, 1));
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    let rec = server_record(&mut s, &acct(), &note()).unwrap();
    assert_eq!(rec.value(1), Some(&b"from a"[..]));
    assert_eq!(rec.value(2), Some(&b"from b"[..]));
    assert!(b.rejections().unwrap().is_empty());
    assert!(b.conflicts(false).unwrap().is_empty());
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
}

/// §9.4 step 2: an unsent review and its `review_undo`, then a clash. The
/// undo names the review by its new ID after the re-identify, so it is not
/// rejected ("a device can undo only its own reviews") and the card is new
/// again.
#[test]
fn clash_renames_the_review_that_an_unsent_undo_names() {
    let mut s = server();
    let mut a = device(1);
    create(&mut a);
    sync(&mut a, &mut s);
    let mut b = copy_device(&mut a, 7);
    let card: RecordId = "c1".into();
    let r = b
        .commit(
            vec![Body::Review {
                card: card.clone(),
                grade: 3,
                duration_ms: 1,
                state_before: vec![],
                state_after: b"s".to_vec(),
            }],
            false,
        )
        .unwrap()[0];
    b.commit(vec![Body::ReviewUndo { review: r }], false)
        .unwrap();
    assert_eq!(b.card_state(&card).unwrap(), None);
    // a takes b's device_seq values on the server first.
    edit(&mut a, 1, b"from a");
    sync(&mut a, &mut s);
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: T0,
    };
    let rep = b.sync(&mut t).unwrap();
    assert!(rep.done, "{rep:?}");
    assert_eq!(rep.reidentified, 1, "{rep:?}");
    sync(&mut a, &mut s);
    let new = b.device_id().unwrap();
    for (name, d) in [("a", &a), ("b", &b)] {
        assert!(
            d.rejections().unwrap().is_empty(),
            "{name}: {:?}",
            d.rejections()
        );
        assert_eq!(
            d.card_state(&card).unwrap(),
            None,
            "{name}: the card is new again"
        );
        let evs = d.card_events(&card).unwrap();
        assert_eq!(evs.len(), 1, "{name}");
        assert_eq!(evs[0].id, EventId::new(new, 1));
        assert!(!evs[0].live, "{name}");
    }
    let undo = s.store.event_by_id(&acct(), &EventId::new(new, 2)).unwrap();
    assert_eq!(undo.outcome.rejection(), None);
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
}

/// §7: schedule state comes from the live event with the highest
/// `(device_time, device_id, device_seq)`, not from server order.
#[test]
fn schedule_state_follows_device_time_then_device_id_then_seq() {
    let review = |card: &str, state: &[u8]| Body::Review {
        card: card.into(),
        grade: 3,
        duration_ms: 1,
        state_before: vec![],
        state_after: state.to_vec(),
    };
    let schedule = |d: &Device, card: &str| d.card_state(&card.into()).unwrap().unwrap().schedule;
    // The review that reaches the server later has the earlier time: it
    // loses.
    let mut s = server();
    let (ca, cb) = (
        Arc::new(AtomicI64::new(T0 + 1000)),
        Arc::new(AtomicI64::new(T0)),
    );
    let (mut a, mut b) = (device_at(1, &ca), device_at(2, &cb));
    a.commit(vec![review("c1", b"late")], false).unwrap();
    b.commit(vec![review("c1", b"early")], false).unwrap();
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    for d in [&a, &b] {
        assert_eq!(schedule(d, "c1"), Some(b"late".to_vec()));
    }
    // The same time: the higher device ID wins, whatever the server order.
    let mut s = server();
    let clock = Arc::new(AtomicI64::new(T0));
    let (mut a, mut b) = (device_at(1, &clock), device_at(2, &clock));
    let ia = a.commit(vec![review("c1", b"a")], false).unwrap()[0];
    let ib = b.commit(vec![review("c1", b"b")], false).unwrap()[0];
    let want = if ia > ib {
        b"a".to_vec()
    } else {
        b"b".to_vec()
    };
    let (first, second) = if ia > ib {
        (&mut a, &mut b)
    } else {
        (&mut b, &mut a)
    };
    sync(first, &mut s);
    sync(second, &mut s);
    sync(first, &mut s);
    for d in [&a, &b] {
        assert_eq!(schedule(d, "c1"), Some(want.clone()));
    }
    // The same time and device: the higher device_seq wins.
    a.commit(vec![review("c2", b"x1")], false).unwrap();
    a.commit(vec![review("c2", b"x2")], false).unwrap();
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    for d in [&a, &b] {
        assert_eq!(schedule(d, "c2"), Some(b"x2".to_vec()));
    }
}

/// §6.2: a `conflict_resolve` goes through the §6.1 check. A resolve after
/// another edit of the field is a new conflict; two devices that choose the
/// same value cause no change and no new conflict.
#[test]
fn conflict_resolve_is_checked_like_an_edit() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    create(&mut a);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    edit(&mut a, 1, b"A");
    edit(&mut b, 1, b"B");
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    let cid = a.conflicts(true).unwrap()[0].id.clone();
    let body = a
        .resolve_body(&cid, vec![(1, b"B".to_vec())], false)
        .unwrap();
    let res = a.commit(vec![body], false).unwrap()[0];
    // b edits the field again before the resolve reaches the server.
    edit(&mut b, 1, b"C");
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let out = s.store.event_by_id(&acct(), &res).unwrap().outcome;
    assert!(out.applied.is_empty(), "{out:?}");
    assert_eq!(out.conflicts.len(), 1, "{out:?}");
    assert!(out.conflict_closed);
    for d in [&a, &b] {
        let open = d.conflicts(true).unwrap();
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0].source, res);
        assert_eq!(open[0].fields[0].proposed, b"B");
        assert_eq!(open[0].fields[0].current.as_deref(), Some(&b"C"[..]));
        assert_eq!(
            d.record(&note()).unwrap().unwrap().value(1),
            Some(&b"C"[..])
        );
    }
    // Both devices resolve the new conflict to the same value.
    let cid = a.conflicts(true).unwrap()[0].id.clone();
    let ba = a
        .resolve_body(&cid, vec![(1, b"D".to_vec())], false)
        .unwrap();
    let bb = b
        .resolve_body(&cid, vec![(1, b"D".to_vec())], false)
        .unwrap();
    a.commit(vec![ba], false).unwrap();
    let rb = b.commit(vec![bb], false).unwrap()[0];
    let records = a.conflicts(false).unwrap().len();
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    let out = s.store.event_by_id(&acct(), &rb).unwrap().outcome;
    assert_eq!(out.rejection(), None);
    assert!(out.applied.is_empty(), "{out:?}");
    assert!(out.conflicts.is_empty(), "{out:?}");
    assert!(!out.conflict_closed, "the first resolve closed it");
    for d in [&a, &b] {
        assert!(d.conflicts(true).unwrap().is_empty());
        assert_eq!(d.conflicts(false).unwrap().len(), records);
        assert_eq!(
            d.record(&note()).unwrap().unwrap().value(1),
            Some(&b"D"[..])
        );
    }
    assert_eq!(a.confirmed_digest().unwrap(), server_digest(&mut s));
    assert_eq!(b.confirmed_digest().unwrap(), server_digest(&mut s));
}

/// §9.2: after a restore, the head jumps by 2^40, so an edit whose base is
/// a `seq` that the restore lost never matches a new version. It becomes a
/// conflict. Without the jump, the lost seq would name the re-sent event
/// and the stale edit would overwrite it silently.
#[test]
fn stale_base_from_lost_seqs_is_a_conflict_after_a_restore() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    create(&mut a);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let backup = s.store.clone();
    edit(&mut a, 1, b"lost");
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let lost = s.store.account_row(&acct()).head_seq;
    assert_eq!(
        b.record(&note()).unwrap().unwrap().fields[&1].version,
        Version::Seq(lost)
    );
    s.store = backup;
    s.store.set_epoch(Epoch::from_postgres(1, 2));
    s.clear_caches();
    // b edits with a base from the lost seqs, while it cannot sync.
    edit(&mut b, 1, b"from b");
    // a sends its lost edit again first.
    sync(&mut a, &mut s);
    let rec = server_record(&mut s, &acct(), &note()).unwrap();
    assert_eq!(rec.value(1), Some(&b"lost"[..]));
    let Version::Seq(v) = rec.fields[&1].version else {
        panic!()
    };
    assert!(v > EPOCH_HEAD_JUMP, "{v}");
    sync(&mut b, &mut s);
    sync(&mut a, &mut s);
    let rec = server_record(&mut s, &acct(), &note()).unwrap();
    assert_eq!(rec.value(1), Some(&b"lost"[..]), "no silent overwrite");
    for d in [&a, &b] {
        let c = d.conflicts(true).unwrap();
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].kind, ConflictKind::Field);
        assert_eq!(c[0].fields[0].proposed, b"from b");
        assert!(d.rejections().unwrap().is_empty());
    }
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
}

/// §8.6: at most 10 000 events and, with more than one event, 1 MiB per
/// batch (refused as a whole); an event over 512 KiB is stored and
/// rejected; a device splits its outbox at 10 000 events.
#[test]
fn batch_and_event_size_limits() {
    let mut s = server();
    let dev = crate::event::test_device(1);
    let ev = |seq: u64, body: Body| {
        Event {
            id: EventId::new(dev, seq),
            kind_version: 1,
            device_time: T0,
            group_id: None,
            group_end: false,
            body,
        }
        .encode()
    };
    let req = |batch: Vec<Vec<u8>>| SyncRequest {
        protocol: PROTOCOL_VERSION,
        client_version: "t".into(),
        device_id: dev,
        epoch: None,
        cursor: 0,
        cursor_hash: [0; 32],
        batch,
        full_bodies: false,
        retired: Vec::new(),
    };
    let review = |i: usize| Body::Review {
        card: format!("c{i}").into(),
        grade: 1,
        duration_ms: 0,
        state_before: vec![],
        state_after: vec![],
    };
    let many: Vec<Vec<u8>> = (1..=MAX_BATCH_EVENTS + 1)
        .map(|i| ev(i as u64, review(i)))
        .collect();
    assert!(matches!(
        s.handle_sync(&acct(), &req(many), T0),
        Err(ServerError::PayloadTooLarge)
    ));
    let create = |id: &str, n: usize| Body::RecordCreate {
        key: RecordKey::new(NOTE, id),
        fields: vec![(0, b"basic".to_vec()), (1, vec![7u8; n])],
        tags: vec![],
    };
    let big: Vec<Vec<u8>> = (1..=3)
        .map(|i| ev(i, create(&format!("b{i}"), 400_000)))
        .collect();
    assert!(big.iter().map(|b| b.len()).sum::<usize>() > MAX_BATCH_BYTES);
    assert!(matches!(
        s.handle_sync(&acct(), &req(big), T0),
        Err(ServerError::PayloadTooLarge)
    ));
    assert!(s.store.events(&acct()).is_empty(), "nothing was stored");
    // Exactly 512 KiB: accepted. One byte more: stored and rejected.
    let base = ev(1, create("e1", 100_000)).len();
    let n = 100_000 + MAX_EVENT_BYTES - base;
    let exact = ev(1, create("e1", n));
    assert_eq!(exact.len(), MAX_EVENT_BYTES);
    let over = ev(2, create("e2", n + 1));
    assert_eq!(over.len(), MAX_EVENT_BYTES + 1);
    let outcome = |s: &mut Server<MemServerStore>, b: Vec<u8>| {
        let SyncResponse::Ok(o) = s.handle_sync(&acct(), &req(vec![b]), T0).unwrap() else {
            panic!()
        };
        let EventResult::Stored { outcome, .. } = &o.results[0].1 else {
            panic!("{:?}", o.results)
        };
        outcome.clone()
    };
    assert_eq!(outcome(&mut s, exact).rejection(), None);
    assert_eq!(outcome(&mut s, over).rejection(), Some("event too large"));
    assert!(server_record(&mut s, &acct(), &RecordKey::new(NOTE, "e1")).is_some());
    assert!(server_record(&mut s, &acct(), &RecordKey::new(NOTE, "e2")).is_none());
    // The device sends 10 000 events per batch.
    let mut s = server();
    let mut a = device(1);
    a.commit((0..=MAX_BATCH_EVENTS).map(review).collect(), false)
        .unwrap();
    assert_eq!(a.build_request().unwrap().batch.len(), MAX_BATCH_EVENTS);
    sync(&mut a, &mut s);
    assert_eq!(s.store.events(&acct()).len(), MAX_BATCH_EVENTS + 1);
    assert_eq!(a.unacked().unwrap(), 0);
}

/// §10: tombstones, archived records, and conflicts count as media
/// references. The expected counts are written out, not computed with the
/// server's reference function.
#[test]
fn deleted_archived_and_conflict_values_keep_their_media() {
    let mut s = Server::new(
        MemServerStore::new(CARD, Epoch::from_postgres(1, 1)),
        hooks().with_media(PrefixMedia),
        ServerConfig {
            snapshot_min_events: 0,
            ..ServerConfig::default()
        },
    );
    let m = |n: u8| {
        let mut v = b"m:".to_vec();
        v.extend_from_slice(&[n; 32]);
        v
    };
    let mk = |id: &str, v: Vec<u8>| Body::RecordCreate {
        key: RecordKey::new(NOTE, id),
        fields: vec![(0, b"basic".to_vec()), (1, v)],
        tags: vec![],
    };
    let (del, arc, con) = (
        RecordKey::new(NOTE, "del"),
        RecordKey::new(NOTE, "arc"),
        RecordKey::new(NOTE, "con"),
    );
    let (mut a, mut b) = (device(1), device(2));
    a.commit(
        vec![
            mk("del", m(1)),
            mk("arc", m(2)),
            mk("con", b"plain".to_vec()),
        ],
        false,
    )
    .unwrap();
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let bodies = vec![
        a.delete_body(&del).unwrap(),
        a.archive_body(&arc).unwrap(),
        a.edit_body(&con, vec![(1, b"other".to_vec())]).unwrap(),
    ];
    a.commit(bodies, false).unwrap();
    let e = b.edit_body(&con, vec![(1, m(3))]).unwrap();
    b.commit(vec![e], false).unwrap();
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let st = |s: &mut Server<MemServerStore>, k: &RecordKey| server_record(s, &acct(), k).unwrap();
    assert_eq!(st(&mut s, &del).status, Status::Deleted);
    assert_eq!(st(&mut s, &del).value(1), Some(&m(1)[..]));
    assert_eq!(st(&mut s, &arc).status, Status::Archived);
    assert_eq!(st(&mut s, &con).value(1), Some(&b"other"[..]));
    let c = b.conflicts(true).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].fields[0].proposed, m(3));
    assert!(
        s.snapshot_refs(&acct()).is_empty(),
        "no snapshot holds them"
    );
    for n in 1..=3u8 {
        let count = s.store.media.blobs.get(&[n; 32]).map_or(0, |r| r.ref_count);
        assert!(count >= 1, "blob {n}: ref count {count}");
    }
}

/// §9.6: a pulled event of an unknown kind stops the applying of pulled
/// events (it is not skipped), while the device still pushes; after an
/// update it continues.
#[test]
fn unknown_pulled_kind_stops_pulling_but_not_pushing() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    b.config_mut()
        .supported
        .remove(&(Kind::TagsChange as u16, 1));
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
    a.commit(vec![create_body("n2")], false).unwrap();
    sync(&mut a, &mut s);
    let n2 = RecordKey::new(NOTE, "n2");
    for id in ["nb", "nb2"] {
        b.commit(vec![create_body(id)], false).unwrap();
        let mut t = DirectTransport {
            server: &mut s,
            account: acct(),
            now: T0,
        };
        let r = b.sync(&mut t).unwrap();
        assert!(r.blocked && !r.done, "{r:?}");
        let st = b.state().unwrap();
        assert_eq!(st.blocked_kind, Some(Kind::TagsChange as u16));
        assert_eq!(st.cursor, 1, "stopped before the unknown event");
        assert!(b.record(&note()).unwrap().is_some());
        assert!(b.record(&n2).unwrap().is_none(), "not skipped");
        assert_eq!(b.unacked().unwrap(), 0, "pushed while blocked");
        assert!(server_record(&mut s, &acct(), &RecordKey::new(NOTE, id)).is_some());
        assert_eq!(b.check_local_view().unwrap(), None);
    }
    b.config_mut().supported = DeviceConfig::default().supported;
    sync(&mut b, &mut s);
    assert!(b.record(&note()).unwrap().unwrap().tags.contains("x"));
    assert!(b.record(&n2).unwrap().is_some());
    sync(&mut a, &mut s);
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
}

/// §9.6: a device keeps unknown keys of a pulled event: the pending group
/// member that it stores has the server's bytes and `body_hash`.
#[test]
fn pulled_body_with_an_unknown_key_keeps_its_bytes() {
    use ciborium::value::Value;
    let mut s = server();
    let mut b = device(2);
    let dev = crate::event::test_device(5);
    let g = [7u8; 16];
    let ev = |seq: u64, end: bool, id: &str| {
        Event {
            id: EventId::new(dev, seq),
            kind_version: 1,
            device_time: T0,
            group_id: Some(g),
            group_end: end,
            body: create_body(id),
        }
        .encode()
    };
    let plain = ev(1, false, "g1");
    let mut v = crate::cbor::from_bytes(&plain).unwrap();
    let Value::Map(env) = &mut v else { panic!() };
    let (_, body) = env
        .iter_mut()
        .find(|(k, _)| *k == Value::Integer(7u64.into()))
        .unwrap();
    let Value::Map(body) = body else { panic!() };
    body.push((Value::Integer(99u64.into()), Value::Text("newer".into())));
    let bytes = crate::cbor::to_bytes(&v);
    assert_ne!(bytes, plain);
    assert_eq!(Event::decode(&bytes).unwrap().body, create_body("g1"));
    let req = |batch: Vec<Vec<u8>>| SyncRequest {
        protocol: PROTOCOL_VERSION,
        client_version: "t".into(),
        device_id: dev,
        epoch: None,
        cursor: 0,
        cursor_hash: [0; 32],
        batch,
        full_bodies: false,
        retired: Vec::new(),
    };
    s.handle_sync(&acct(), &req(vec![bytes.clone()]), T0)
        .unwrap();
    let stored = s.store.event_by_id(&acct(), &EventId::new(dev, 1)).unwrap();
    assert_eq!(stored.body_hash, blake3_hash(&bytes));
    assert_eq!(stored.bytes.as_deref(), Some(&bytes[..]));
    sync(&mut b, &mut s);
    let (got, hash): (Vec<u8>, Vec<u8>) = b
        .connection()
        .query_row("SELECT bytes, body_hash FROM c_pending", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(got, bytes);
    assert_eq!(hash, blake3_hash(&bytes).to_vec());
    s.handle_sync(&acct(), &req(vec![ev(2, true, "g2")]), T0)
        .unwrap();
    sync(&mut b, &mut s);
    assert!(b.pending_ids().unwrap().is_empty());
    assert!(b.record(&RecordKey::new(NOTE, "g1")).unwrap().is_some());
    assert_eq!(b.confirmed_digest().unwrap(), server_digest(&mut s));
}

/// §6.3, §9.5: a tombstone counts as existing. A `record_create` on a
/// deleted record ID is not a new record: with other values it is a
/// "deleted on A, edited on B" conflict, with the same values nothing.
#[test]
fn create_on_a_tombstone_counts_as_existing() {
    let mut s = server();
    let (mut a, mut b, mut c) = (device(1), device(2), device(3));
    create(&mut a);
    let del = a.delete_body(&note()).unwrap();
    a.commit(vec![del], false).unwrap();
    sync(&mut a, &mut s);
    // b has not seen the record and creates the same ID.
    b.commit(
        vec![Body::RecordCreate {
            key: note(),
            fields: vec![(0, b"basic".to_vec()), (1, b"new front".to_vec())],
            tags: vec![],
        }],
        false,
    )
    .unwrap();
    sync(&mut b, &mut s);
    let rec = server_record(&mut s, &acct(), &note()).unwrap();
    assert_eq!(rec.status, Status::Deleted);
    assert_eq!(rec.value(1), Some(&b"front"[..]));
    assert!(b.rejections().unwrap().is_empty());
    let cs = b.conflicts(true).unwrap();
    assert_eq!(cs.len(), 1, "{cs:?}");
    assert_eq!(cs[0].kind, ConflictKind::EditOnDeleted);
    assert_eq!(cs[0].fields[0].proposed, b"new front");
    assert_eq!(b.record(&note()).unwrap().unwrap().status, Status::Deleted);
    // The same values as the tombstone: no change, no conflict.
    create(&mut c);
    sync(&mut c, &mut s);
    assert!(c.rejections().unwrap().is_empty());
    assert_eq!(c.conflicts(true).unwrap().len(), 1, "only b's");
    assert_eq!(
        server_record(&mut s, &acct(), &note()).unwrap().status,
        Status::Deleted
    );
}

/// Regression of sim seed 1880341713256541 (fix 79cb04e): a live socket
/// stood at a cursor that a log prune then put below the horizon. The live
/// message is empty (no events, no digest); the device's POST gets
/// `snapshot_required` and installs a snapshot.
#[test]
fn live_socket_below_the_log_horizon_leads_to_a_snapshot() {
    let mut s = server();
    let (mut a, mut b) = (device(1), device(2));
    create(&mut a);
    sync(&mut a, &mut s);
    sync(&mut b, &mut s);
    let b_id = b.device_id().unwrap();
    let cursor = b.state().unwrap().cursor;
    let mut live = LiveHub::new();
    live.open(&acct(), b_id, cursor);
    edit(&mut a, 1, b"edited");
    sync(&mut a, &mut s);
    let later = T0 + s.cfg.log_retention_ms + 1;
    let horizon = s.prune_log(&acct(), later).unwrap();
    assert!(horizon > cursor, "horizon {horizon}, cursor {cursor}");
    let msgs = live.poll(&mut s, &acct()).unwrap();
    assert_eq!(msgs.len(), 1);
    let (id, msg) = &msgs[0];
    assert_eq!(*id, b_id);
    assert_eq!(msg.from_cursor, cursor);
    assert!(msg.events.is_empty() && msg.digest.is_none() && msg.results.is_empty());
    let direct = s.live_message(&acct(), b_id, cursor).unwrap().unwrap();
    assert!(direct.events.is_empty() && direct.digest.is_none());
    assert_eq!(b.handle_live(msg.clone()).unwrap(), Next::Again);
    assert_eq!(b.state().unwrap().cursor, cursor);
    // A plain sync request below the horizon.
    let req = b.build_request().unwrap();
    let resp = s.handle_sync(&acct(), &req, later).unwrap();
    assert!(
        matches!(resp, SyncResponse::SnapshotRequired { .. }),
        "{resp:?}"
    );
    assert_eq!(b.handle_response(resp).unwrap(), Next::Snapshot);
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: later,
    };
    let r = b.sync(&mut t).unwrap();
    assert!(r.done && r.snapshots == 1, "{r:?}");
    assert_eq!(
        b.record(&note()).unwrap().unwrap().value(1),
        Some(&b"edited"[..])
    );
    assert_eq!(b.confirmed_digest().unwrap(), server_digest(&mut s));
    assert_eq!(b.check_local_view().unwrap(), None);
}

/// Regression of sim seed 1880344775098460 (fix 79cb04e, `touched_keys`):
/// a review of c1, then `card_remap` c1→c2 (the review moves to c2), then
/// c3→c1 (which drops c1→c2). The review sits on c2 although c1 resolves
/// to c1. After an epoch change the device sends its outbox again and
/// installs a snapshot: the outbox review is applied after both remaps, so
/// the local view holds it on c1, the confirmed state on c2. Its
/// confirmation rebuilds only the cards it touches; c2 is among them only
/// through the review's card in the confirmed state.
#[test]
fn rebuild_after_remaps_in_another_order_finds_the_review_card() {
    let mut s = server();
    let mut a = device(1);
    let card = |c: &str| -> RecordId { c.into() };
    let review = a
        .commit(
            vec![Body::Review {
                card: card("c1"),
                grade: 3,
                duration_ms: 1,
                state_before: vec![],
                state_after: b"s".to_vec(),
            }],
            false,
        )
        .unwrap()[0];
    sync(&mut a, &mut s);
    for (old, new) in [("c1", "c2"), ("c3", "c1")] {
        s.write(
            &acct(),
            vec![Body::CardRemap {
                old: card(old),
                new: card(new),
            }],
            false,
            T0,
        )
        .unwrap();
    }
    sync(&mut a, &mut s);
    let on = |d: &Device, c: &str| {
        d.card_events(&card(c))
            .unwrap()
            .iter()
            .any(|e| e.id == review)
    };
    assert!(on(&a, "c2") && !on(&a, "c1"));
    s.store.set_epoch(Epoch::from_postgres(1, 2));
    s.clear_caches();
    sync(&mut a, &mut s);
    assert_eq!(a.check_local_view().unwrap(), None);
    assert!(on(&a, "c2") && !on(&a, "c1"));
    assert_eq!(
        a.card_state(&card("c2")).unwrap().and_then(|c| c.schedule),
        Some(b"s".to_vec())
    );
    assert_eq!(a.card_state(&card("c1")).unwrap(), None);
}

#[test]
fn rate_limit_refills_and_keeps_accounts_apart() {
    let l = RateLimiter::new(1000.0, 2.0);
    let (a, b) = (AccountId("a".into()), AccountId("b".into()));
    assert!(l.check(&a, T0).is_ok() && l.check(&a, T0).is_ok());
    assert!(matches!(
        l.check(&a, T0),
        Err(ServerError::TooManyRequests { retry_after_ms: 1 })
    ));
    assert!(l.check(&b, T0).is_ok());
    assert!(l.check(&a, T0 + 1).is_ok());
    // A clock that goes back refills nothing.
    assert!(l.check(&a, T0 - 1000).is_err());
    assert!(RateLimiter::new(0.0, 0.0).check(&a, T0).is_ok());
}

/// §7, §9.4: a review acked under the old device ID and an unsent
/// `review_undo`, then a clash. The undo gets the new ID but still names
/// the review by the old one, which the device retired; the server accepts
/// it as the device's own review.
#[test]
fn undo_of_a_review_acked_under_a_retired_id_is_accepted() {
    let mut s = server();
    let mut a = device(1);
    create(&mut a);
    let card: RecordId = "c1".into();
    let r = a
        .commit(
            vec![Body::Review {
                card: card.clone(),
                grade: 3,
                duration_ms: 1,
                state_before: vec![],
                state_after: b"s".to_vec(),
            }],
            false,
        )
        .unwrap()[0];
    sync(&mut a, &mut s);
    let mut b = copy_device(&mut a, 7);
    b.commit(vec![Body::ReviewUndo { review: r }], false)
        .unwrap();
    // a takes b's next device_seq on the server first.
    edit(&mut a, 1, b"from a");
    sync(&mut a, &mut s);
    let mut t = DirectTransport {
        server: &mut s,
        account: acct(),
        now: T0,
    };
    let rep = b.sync(&mut t).unwrap();
    assert!(rep.done, "{rep:?}");
    assert_eq!(rep.reidentified, 1, "{rep:?}");
    sync(&mut a, &mut s);
    for (name, d) in [("a", &a), ("b", &b)] {
        assert!(
            d.rejections().unwrap().is_empty(),
            "{name}: {:?}",
            d.rejections()
        );
        assert_eq!(d.card_state(&card).unwrap(), None, "{name}: undone");
    }
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
    // A device that never held the old ID still cannot undo the review.
    let mut c = device(9);
    sync(&mut c, &mut s);
    let r2 = a
        .commit(
            vec![Body::Review {
                card: card.clone(),
                grade: 3,
                duration_ms: 1,
                state_before: vec![],
                state_after: b"t".to_vec(),
            }],
            false,
        )
        .unwrap()[0];
    sync(&mut a, &mut s);
    sync(&mut c, &mut s);
    c.commit(vec![Body::ReviewUndo { review: r2 }], false)
        .unwrap();
    sync(&mut c, &mut s);
    assert_eq!(c.rejections().unwrap().len(), 1);
}
