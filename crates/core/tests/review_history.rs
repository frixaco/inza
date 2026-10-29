//! Deleting review history (SYNC §5.2 `review_history_delete`, §7; ABOUT:
//! destroying review history needs explicit confirmation).

mod common;

use common::*;
use inza_core::api;
use inza_core::sched::{Due, Grade, Phase};
use inza_core::{Error, Store};
use serde_json::json;

fn two_cards() -> (Store, Clock) {
    let (mut s, clock) = new_store();
    s.create_deck(Some("me/h"), "History").unwrap();
    for id in ["a", "b"] {
        s.create_note("me/h", basic(id, id, "x"), &Default::default())
            .unwrap();
    }
    (s, clock)
}

#[test]
fn deleted_history_makes_the_card_new_again() {
    let (mut s, _clock) = two_cards();
    let (a, b) = ("me/h:a:", "me/h:b:");
    let Due::New { position } = row(&mut s, a).due else {
        panic!()
    };
    answer(&mut s, b, Grade::Good);
    answer(&mut s, a, Grade::Easy);
    answer(&mut s, a, Grade::Again);
    // A schedule event too: forget keeps the history.
    s.set_due(
        &[a.to_string()],
        inza_core::sched::DueDateSpec {
            min_days: 2,
            max_days: 2,
            reset_interval: false,
        },
    )
    .unwrap();
    let b_row = row(&mut s, b);
    let b_history = history(&s, b);

    s.delete_review_history(&[a.to_string()]).unwrap();
    assert!(history(&s, a).is_empty());
    // No live event is left: the card is new again at its position (§7).
    let r = row(&mut s, a);
    assert_eq!(
        (r.phase, r.due, r.reps, r.lapses, r.interval_days),
        (Phase::New, Due::New { position }, 0, 0, 0)
    );
    assert_eq!(s.memory_state(a, &[]).unwrap(), None);
    assert!(queue_ids(&mut s, &all()).contains(&a.to_string()));
    // Other cards are untouched.
    assert_eq!(row(&mut s, b), b_row);
    assert_eq!(history(&s, b), b_history);

    // The deleted reviews and schedule changes cannot be undone; undo goes
    // on with the operations before them and never brings them back.
    assert_eq!(s.undo().unwrap(), "Answer");
    assert!(history(&s, b).iter().all(|e| !e.3));
    assert_eq!(s.undo().unwrap(), "Add note");
    assert!(history(&s, a).is_empty());
    assert_eq!(phase(&mut s, a), Phase::New);
    assert_eq!(s.device().check_local_view().unwrap(), None);
}

#[test]
fn deleting_history_needs_confirmation_through_the_api() {
    let (mut s, _clock) = two_cards();
    answer(&mut s, "me/h:a:", Grade::Good);
    for args in [
        json!({"cards": ["me/h:a:"]}),
        json!({"cards": ["me/h:a:"], "confirm": false}),
    ] {
        let e = api::call(&mut s, "delete_review_history", &args).unwrap_err();
        let j = api::error_json(&e);
        assert_eq!(j["kind"], "invalid");
        assert!(j["message"].as_str().unwrap().contains("confirm"), "{j}");
    }
    assert_eq!(history(&s, "me/h:a:").len(), 1);
    let e = api::call(
        &mut s,
        "delete_review_history",
        &json!({"cards": ["me/h:nope:"], "confirm": true}),
    )
    .unwrap_err();
    assert_eq!(api::error_json(&e)["kind"], "not_found");
    assert_eq!(history(&s, "me/h:a:").len(), 1);
    api::call(
        &mut s,
        "delete_review_history",
        &json!({"cards": ["me/h:a:"], "confirm": true}),
    )
    .unwrap();
    assert!(history(&s, "me/h:a:").is_empty());
    assert!(matches!(
        s.delete_review_history(&["me/h:zz:".into()]),
        Err(Error::NotFound(_))
    ));
}
