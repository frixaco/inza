//! The `inza` binary as agents use it: exit status, `--json` output, and
//! the deck → study → export path on a fresh profile.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

fn inza(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_inza"))
        .args(args)
        .current_dir(dir)
        .env("INZA_DATA_DIR", dir.join("profile"))
        .env_remove("INZA_SERVER")
        .env_remove("INZA_PROFILE")
        .output()
        .expect("inza runs")
}

fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&o.stdout)))
}

fn ok(dir: &Path, args: &[&str]) -> Value {
    let o = inza(dir, args);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    json(&o)
}

#[test]
fn deck_check_reports_problems_with_status_1() {
    let t = tempfile::tempdir().unwrap();
    ok(t.path(), &["deck", "new", "d", "--id", "me/d", "--json"]);
    assert_eq!(
        ok(t.path(), &["deck", "check", "d", "--json"])["valid"],
        true
    );

    let notes = t.path().join("d/notes/examples.yaml");
    let text = std::fs::read_to_string(&notes).unwrap();
    std::fs::write(&notes, text.replacen("answer:", "answr:", 1)).unwrap();
    let o = inza(t.path(), &["deck", "check", "d", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    let v = json(&o);
    assert_eq!(v["valid"], false);
    let codes: Vec<&str> = v["problems"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["code"].as_str())
        .collect();
    assert!(codes.contains(&"field.unknown"), "{codes:?}");
}

#[test]
fn errors_are_json_on_stdout_with_a_kind() {
    let t = tempfile::tempdir().unwrap();
    let o = inza(t.path(), &["note", "show", "me/none:x", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(json(&o)["error"]["kind"], "not_found");

    // A note with a format problem carries the validator's problems.
    ok(t.path(), &["deck", "create", "me/d", "D", "--json"]);
    let o = inza(
        t.path(),
        &[
            "note",
            "add",
            "me/d",
            "--json",
            "--note",
            "{type: prompt_response, prompt: P, answr: A}",
        ],
    );
    let e = &json(&o)["error"];
    assert_eq!(e["kind"], "deck");
    let p = e["problems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["code"] == "field.unknown")
        .unwrap();
    assert_eq!(
        (p["line"].as_u64(), p["column"].as_u64()),
        (Some(1), Some(36))
    );

    // A usage error from clap exits 2.
    assert_eq!(
        inza(t.path(), &["study", "--grade", "5"]).status.code(),
        Some(2)
    );
}

#[test]
fn import_study_and_export_round_trip() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    ok(dir, &["deck", "new", "d", "--id", "me/d", "--json"]);
    // Without --yes and without a terminal, nothing is applied.
    assert_eq!(
        ok(dir, &["deck", "import", "d", "--json"])["applied"],
        false
    );
    assert_eq!(ok(dir, &["deck", "list", "--json"]), Value::Array(vec![]));
    assert_eq!(
        ok(dir, &["deck", "import", "d", "--yes", "--json"])["applied"],
        true
    );

    // A note without `id` gets one; an `id:` inside a value is not the ID.
    let added = ok(
        dir,
        &[
            "note",
            "add",
            "me/d",
            "--json",
            "--note",
            "type: prompt_response\nprompt: \"id: x\"\nanswer: B",
        ],
    );
    let key = added["key"].as_str().unwrap();
    assert!(key.starts_with("me/d:n-"), "{key}");

    // The agent pair: show the next card, then grade it.
    let card = ok(dir, &["study", "--json", "--show-back"]);
    let id = card["card_id"].as_str().unwrap().to_string();
    assert!(card["back"].as_str().is_some());
    let r = ok(dir, &["study", "--card", &id, "--grade", "good", "--json"]);
    assert_eq!(r["card_id"], id.as_str());
    let history = ok(dir, &["card", "history", &id, "--json"]);
    assert_eq!(history[0]["grade"], "good");

    ok(dir, &["note", "edit", key, "--set", "answer=C", "--json"]);
    ok(dir, &["deck", "export", "me/d", "out.zip", "--json"]);
    let check = ok(dir, &["deck", "check", "out.zip", "--json"]);
    assert_eq!(check["notes"], 4);

    // Undo reverts the last change (the edit).
    assert_eq!(ok(dir, &["undo", "--json"])["undone"], "Edit note");
    let note = ok(dir, &["note", "show", key, "--json"]);
    assert_eq!(note["note"]["answer"][0]["html"], "B");
}

#[test]
fn settings_reject_unknown_and_protected_keys() {
    let t = tempfile::tempdir().unwrap();
    ok(t.path(), &["deck", "create", "me/d", "D", "--json"]);
    for bad in [
        "id=other",
        "fsrs_parameters=[]",
        "new_per_dya=5",
        "new_per_day=lots",
    ] {
        let o = inza(t.path(), &["settings", "set", "--deck", "me/d", bad]);
        assert_eq!(o.status.code(), Some(1), "{bad}");
    }
    let p = ok(
        t.path(),
        &[
            "settings",
            "set",
            "--deck",
            "me/d",
            "new_per_day=7",
            "--json",
        ],
    );
    assert_eq!(
        (p["id"].as_str(), p["preset"]["new_per_day"].as_u64()),
        (Some("default"), Some(7))
    );
}
