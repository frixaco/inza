//! The JSON surface of the FFI and WASM bindings (`inza_core::api`): the
//! same operations as `Store`, and errors as `{kind, message}`.

mod common;

use common::*;
use inza_core::api::{call, call_json, error_json};
use inza_core::{Error, Store};
use serde_json::{Value, json};

fn err(s: &mut Store, op: &str, args: Value) -> Value {
    error_json(&call(s, op, &args).unwrap_err())
}

#[test]
fn errors_have_kinds() {
    let (mut s, _clock) = new_store();
    let e = err(&mut s, "no_such_op", json!({}));
    assert_eq!(e["kind"], "invalid");
    assert!(e["message"].as_str().unwrap().contains("no_such_op"));
    // A missing or mistyped argument names the argument.
    let e = err(&mut s, "deck", json!({}));
    assert_eq!(e["kind"], "invalid");
    assert!(e["message"].as_str().unwrap().contains("`id`"), "{e}");
    let e = err(&mut s, "create_deck", json!({"title": 5}));
    assert_eq!(e["kind"], "invalid");
    assert!(e["message"].as_str().unwrap().contains("`title`"), "{e}");
    // Unknown records.
    assert_eq!(
        err(&mut s, "deck", json!({"id": "no/deck"}))["kind"],
        "not_found"
    );
    assert_eq!(
        err(&mut s, "note", json!({"key": "no/deck:n"}))["kind"],
        "not_found"
    );
    assert_eq!(
        err(
            &mut s,
            "suspend",
            json!({"cards": ["no/deck:n:"], "suspended": true})
        )["kind"],
        "not_found"
    );
    assert_eq!(err(&mut s, "undo", json!({}))["kind"], "nothing_to_undo");

    call(
        &mut s,
        "create_deck",
        &json!({"id": "me/api", "title": "API"}),
    )
    .unwrap();
    s.create_note("me/api", basic("n", "q", "a"), &Default::default())
        .unwrap();
    for grade in [json!(0), json!(5), json!("good")] {
        let e = err(
            &mut s,
            "answer",
            json!({"card": "me/api:n:", "grade": grade}),
        );
        assert_eq!(e["kind"], "invalid", "{grade}");
    }
    // A note that breaks the deck format lists its problems.
    let mut bad = serde_json::to_value(basic("bad", "q", "a")).unwrap();
    bad["answer"] = json!([{"html": "<img src=\"x\">"}]);
    let e = err(
        &mut s,
        "create_note",
        json!({"deck": "me/api", "note": bad}),
    );
    assert_eq!(e["kind"], "deck");
    assert!(!e["problems"].as_array().unwrap().is_empty(), "{e}");

    // JSON text: empty arguments are `{}`; text that is not JSON is invalid.
    assert!(call_json(&mut s, "decks", "").is_ok());
    let e = call_json(&mut s, "decks", "{not json").unwrap_err();
    assert!(matches!(e, Error::Invalid(_)));
}

#[test]
fn operations_round_trip_through_json() {
    let (mut s, _clock) = new_store();
    let id = call(
        &mut s,
        "create_deck",
        &json!({"id": "me/api", "title": "API"}),
    )
    .unwrap();
    assert_eq!(id, "me/api");
    let note = serde_json::to_value(with_reverse("n", "q", "a")).unwrap();
    let key = call(
        &mut s,
        "create_note",
        &json!({"deck": "me/api", "note": note}),
    )
    .unwrap();
    assert_eq!(key, "me/api:n");
    let cards = call(&mut s, "note_cards", &json!({"key": "me/api:n"})).unwrap();
    assert_eq!(cards.as_array().unwrap().len(), 2);

    let q = call(&mut s, "queue", &json!({"filter": {"decks": ["me/api"]}})).unwrap();
    assert_eq!(q["counts"]["new"], 2);
    let next = call(&mut s, "next_card", &json!({})).unwrap();
    assert_eq!(next["card_id"], "me/api:n:");
    let r = call(
        &mut s,
        "answer",
        &json!({"card": "me/api:n:", "grade": 3, "duration_ms": 1500}),
    )
    .unwrap();
    assert_eq!(r["card_id"], "me/api:n:");
    assert_eq!(
        r["counts"],
        serde_json::to_value(s.queue(&all()).unwrap().counts).unwrap()
    );
    let h = call(&mut s, "card_history", &json!({"card": "me/api:n:"})).unwrap();
    let h = h.as_array().unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!((h[0][1].clone(), h[0][3].clone()), (json!(3), json!(true)));
    assert_eq!(call(&mut s, "undo_label", &json!({})).unwrap(), "Answer");
    assert_eq!(call(&mut s, "undo", &json!({})).unwrap(), "Answer");

    call(
        &mut s,
        "change_tags",
        &json!({"notes": ["me/api:n"], "add": ["a/b"]}),
    )
    .unwrap();
    assert_eq!(
        call(&mut s, "rename_tag", &json!({"from": "a", "to": "c"})).unwrap(),
        1
    );
    assert_eq!(
        call(&mut s, "tags", &json!({})).unwrap(),
        json!([["c/b", 1]])
    );
    let page = call(
        &mut s,
        "search",
        &json!({"query": {"tags": ["c"], "limit": 1}}),
    )
    .unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["counts"]["new"], 2);
    assert_eq!(page["rows"].as_array().unwrap().len(), 1);
    let stats = call(&mut s, "stats", &json!({"days": 3})).unwrap();
    assert_eq!(stats["total_cards"], 2);
    assert_eq!(stats["forecast"].as_array().unwrap().len(), 3, "{stats}");
    let counts = call(&mut s, "deck_counts", &json!({})).unwrap();
    assert_eq!(
        counts,
        json!([{"deck_id": "me/api", "counts": {"new": 2, "learning": 0, "review": 0},
            "reviews_today": 0, "total_cards": 2}])
    );
    assert_eq!(call(&mut s, "conflicts", &json!({})).unwrap(), json!([]));
}

/// `set_due` takes the due-date syntax as a string: `"5!"` is due in five
/// days with the interval set to five; a bad string names the syntax.
#[test]
fn set_due_accepts_due_date_strings() {
    use inza_core::sched::{Due, Phase};
    let (mut s, _clock) = new_store();
    s.create_deck(Some("me/d"), "D").unwrap();
    s.create_note("me/d", basic("a", "a", "x"), &Default::default())
        .unwrap();
    let card = "me/d:a:";
    let today = s.today().unwrap().today;
    call(&mut s, "set_due", &json!({"cards": [card], "spec": "5!"})).unwrap();
    let r = row(&mut s, card);
    assert_eq!(r.phase, Phase::Review);
    assert_eq!(r.due, Due::Day { day: today + 5 });
    assert_eq!(r.interval_days, 5);
    let e = err(&mut s, "set_due", json!({"cards": [card], "spec": "5!!"}));
    assert_eq!(e["kind"], "invalid");
    assert!(e["message"].as_str().unwrap().contains("`spec`"), "{e}");
    // The structured form still works.
    call(
        &mut s,
        "set_due",
        &json!({"cards": [card], "spec": {"min_days": 0, "max_days": 0, "reset_interval": false}}),
    )
    .unwrap();
    assert_eq!(row(&mut s, card).due, Due::Day { day: today });
}
