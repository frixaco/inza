//! The `inza` binary as agents use it, offline: each command's `--json`
//! output, exit status, and error kind, and the state each change leaves
//! (read back with another command).

mod common;

use common::{Env, error_of, json, stdout, strings};
use serde_json::Value;

/// A package with three prompt_response notes, `a` `b` `c`, in that order.
fn write_package(e: &Env, dir: &str, title: &str, notes: &[(&str, &str, &str)]) {
    e.write(
        &format!("{dir}/deck.yaml"),
        &format!("format: open-deck\nid: me/p\ntitle: {title}\n"),
    );
    let mut t = String::from("notes:\n");
    for (id, prompt, answer) in notes {
        t.push_str(&format!(
            "  - {{id: {id}, type: prompt_response, prompt: \"{prompt}\", answer: \"{answer}\"}}\n"
        ));
    }
    e.write(&format!("{dir}/notes/n.yaml"), &t);
}

fn abc(e: &Env) {
    write_package(
        e,
        "pkg",
        "P",
        &[("a", "PA", "AA"), ("b", "PB", "AB"), ("c", "PC", "AC")],
    );
    e.ok(&["deck", "import", "pkg", "--yes"]);
}

fn answer_html(e: &Env, key: &str) -> Value {
    e.ok(&["note", "show", key])["note"]["answer"][0]["html"].clone()
}

fn card<'a>(rows: &'a Value, id: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["card_id"] == id)
        .unwrap_or_else(|| panic!("no card {id} in {rows}"))
}

#[test]
fn deck_check_reports_problems_with_status_1() {
    let e = Env::new();
    e.ok(&["deck", "new", "d", "--id", "me/d"]);
    assert_eq!(e.ok(&["deck", "check", "d"])["valid"], true);

    let notes = e.dir().join("d/notes/examples.yaml");
    let text = std::fs::read_to_string(&notes).unwrap();
    std::fs::write(&notes, text.replacen("answer:", "answr:", 1)).unwrap();
    let o = e.run(&["deck", "check", "d", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    let v = json(&o);
    assert_eq!(v["valid"], false);
    let codes = strings(&v["problems"], "code");
    assert!(codes.contains(&"field.unknown".to_string()), "{codes:?}");

    // In text, the problems are the result: on stdout, with the fix.
    let o = e.run(&["deck", "check", "d"]);
    assert_eq!(o.status.code(), Some(1));
    let t = stdout(&o);
    assert!(t.contains("answr") && t.contains("problem"), "{t}");

    // A path that does not exist is a problem too, not a crash.
    let o = e.run(&["deck", "check", "nowhere", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(json(&o)["problems"][0]["code"], "package.unreadable");
}

#[test]
fn errors_are_json_on_stdout_with_a_kind() {
    let e = Env::new();
    e.err(&["note", "show", "me/none:x"], "not_found");

    // A note with a format problem carries the validator's problems, at
    // the position in the text as given.
    e.ok(&["deck", "create", "me/d", "D"]);
    let o = e.run(&[
        "note",
        "add",
        "me/d",
        "--json",
        "--note",
        "{type: prompt_response, prompt: P, answr: A}",
    ]);
    error_of(&o, &[], "deck");
    let p = json(&o)["error"]["problems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["code"] == "field.unknown")
        .cloned()
        .unwrap();
    assert_eq!(
        (p["line"].as_u64(), p["column"].as_u64()),
        (Some(1), Some(36))
    );

    // Without --json: the error on stderr, nothing on stdout.
    let o = e.run(&["note", "show", "me/none:x"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(o.stdout.is_empty());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.starts_with("error: not found: note me/none:x"), "{err}");
    // A missing deck, note, or card names the command that lists them.
    assert!(err.contains("inza note list"), "{err}");
    let msg = e.err(&["card", "show", "me/d:x"], "not_found");
    assert!(msg.contains("inza card list"), "{msg}");

    // Arguments that do not parse exit 2; with --json, the error is JSON
    // on stdout too, of kind `usage`.
    for args in [
        &["study", "--grade", "5"][..],
        &["stats", "--days", "0"],
        &["login", "--token", "t", "--account", "a"],
        &["frobnicate"],
    ] {
        assert_eq!(e.run(args).status.code(), Some(2), "{args:?}");
        let o = e.run(&[args, &["--json"]].concat());
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        let v = json(&o);
        assert_eq!(v["error"]["kind"], "usage", "{args:?}: {v}");
        assert!(
            !v["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("error:"),
            "{v}"
        );
    }
    // `--json` after `--` is a value, not the flag.
    let o = e.run(&["note", "show", "--", "--json", "x"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.is_empty());
}

#[test]
fn deck_new_checks_the_id_and_never_overwrites() {
    let e = Env::new();
    let v = e.ok(&["deck", "new", "My Deck"]);
    assert_eq!(v["id"], "me/My-Deck");
    let deck_yaml = e.dir().join("My Deck/deck.yaml");
    let before = std::fs::read_to_string(&deck_yaml).unwrap();
    assert!(before.contains("title: \"My Deck\""), "{before}");

    let msg = e.err(&["deck", "new", "My Deck", "--id", "me/other"], "usage");
    assert!(msg.contains("--force"), "{msg}");
    assert_eq!(std::fs::read_to_string(&deck_yaml).unwrap(), before);
    e.ok(&["deck", "new", "My Deck", "--id", "me/other", "--force"]);
    assert!(
        std::fs::read_to_string(&deck_yaml)
            .unwrap()
            .contains("id: \"me/other\"")
    );

    e.err(&["deck", "new", "x", "--id", "me/a b"], "usage");
    e.err(&["deck", "new", "y", "--id", "me:y"], "usage");
    assert!(!e.dir().join("x").exists() && !e.dir().join("y").exists());
}

#[test]
fn import_previews_then_merges_per_field() {
    let e = Env::new();
    abc(&e);
    // The learner changes a's answer; the package changes a's answer
    // differently, b's answer, and drops c.
    e.ok(&["note", "edit", "me/p:a", "--set", "answer=mine"]);
    write_package(
        &e,
        "pkg2",
        "P",
        &[("a", "PA", "theirs"), ("b", "PB", "AB2")],
    );

    for args in [
        &["deck", "import", "pkg2", "--preview"][..],
        &["deck", "import", "pkg2"],
    ] {
        let v = e.ok(args);
        assert_eq!(v["applied"], false);
        let p = &v["preview"];
        assert_eq!(p["target"]["mode"], "update");
        let a = p["updated"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["note_id"] == "a")
            .unwrap();
        assert_eq!(a["conflicts"][0]["field"], "answer");
        assert_eq!(a["conflicts"][0]["chosen"], "learner");
        assert_eq!(p["missing"][0]["note_id"], "c");
        assert_eq!(p["missing"][0]["choice"], "keep");
    }
    assert_eq!(answer_html(&e, "me/p:b"), "AB", "a preview changes nothing");

    // Defaults: the learner's value, the package's one-sided change, keep.
    assert_eq!(e.ok(&["deck", "import", "pkg2", "--yes"])["applied"], true);
    assert_eq!(answer_html(&e, "me/p:a"), "mine");
    assert_eq!(answer_html(&e, "me/p:b"), "AB2");
    assert_eq!(e.ok(&["note", "show", "me/p:c"])["status"], "live");

    // The flags choose the package and remove missing notes, except the
    // ones kept in an earlier import (DECK_DESIGN §11: remembered).
    write_package(&e, "pkg3", "P", &[("a", "PA", "theirs3")]);
    let v = e.ok(&[
        "deck",
        "import",
        "pkg3",
        "--yes",
        "--conflicts",
        "package",
        "--remove-missing",
    ]);
    let missing: Vec<(String, String, bool)> = v["preview"]["missing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            let s = |k: &str| m[k].as_str().unwrap().to_string();
            (
                s("note_id"),
                s("choice"),
                m["remembered"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        missing,
        [
            ("b".into(), "remove".into(), false),
            ("c".into(), "keep".into(), true)
        ]
    );
    assert_eq!(answer_html(&e, "me/p:a"), "theirs3");
    assert_eq!(e.ok(&["note", "show", "me/p:b"])["status"], "archived");
    assert_eq!(e.ok(&["note", "show", "me/p:c"])["status"], "live");
    // A choice per note removes a remembered one.
    e.ok(&[
        "deck",
        "import",
        "pkg3",
        "--yes",
        "--choices",
        r#"{"missing": {"c": "remove"}}"#,
    ]);
    assert_eq!(e.ok(&["note", "show", "me/p:c"])["status"], "archived");
    let live = strings(&e.ok(&["note", "list", "me/p"]), "note_id");
    assert_eq!(live, ["a"]);

    // --choices sets the same choices; bad JSON is a usage error.
    e.err(
        &["deck", "import", "pkg2", "--yes", "--choices", "{bad"],
        "usage",
    );
    e.err(
        &["deck", "import", "pkg2", "--yes", "--update", "me/none"],
        "not_found",
    );

    // A separate deck gets its own ID and its own notes.
    let v = e.ok(&["deck", "import", "pkg2", "--yes", "--separate=me/copy"]);
    assert_eq!(v["deck"], "me/copy");
    assert_eq!(answer_html(&e, "me/copy:a"), "theirs");
    assert_eq!(
        strings(&e.ok(&["note", "list", "me/copy"]), "note_id"),
        ["a", "b"]
    );
    // Each deck counts its own live notes and cards (me/p:c is archived).
    let rows = e.ok(&["deck", "list"]);
    assert_eq!(strings(&rows, "id"), ["me/copy", "me/p"]);
    let n = |i: usize, k: &str| (rows[i]["notes"].clone(), rows[i]["due"][k].clone());
    assert_eq!(
        (n(0, "new"), n(1, "new")),
        ((2.into(), 2.into()), (1.into(), 1.into())),
        "{rows}"
    );
}

#[test]
fn import_warns_when_the_title_differs() {
    let e = Env::new();
    abc(&e);
    write_package(&e, "other", "Another deck", &[("a", "PA", "AA")]);
    let v = e.ok(&["deck", "import", "other", "--preview"]);
    assert_eq!(v["preview"]["target"]["title_differs"], true);
    // DECK_DESIGN §11: then the default is a separate deck.
    assert_eq!(v["preview"]["target"]["mode"], "separate");
    let t = stdout(&e.run(&["deck", "import", "other", "--preview"]));
    assert!(t.contains("may be unrelated"), "{t}");
}

#[test]
fn export_keeps_ids_and_never_overwrites() {
    let e = Env::new();
    abc(&e);
    e.ok(&["note", "edit", "me/p:a", "--set", "personal=my mnemonic"]);

    let v = e.ok(&["deck", "export", "me/p", "out"]);
    assert_eq!(
        (v["zip"].as_bool(), v["files"].as_u64()),
        (Some(false), Some(2))
    );
    // The note files of an exported folder, as one text.
    let notes = |dir: &str| -> String {
        let mut files: Vec<_> = std::fs::read_dir(e.dir().join(dir).join("notes"))
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        files.sort();
        files
            .iter()
            .map(|f| std::fs::read_to_string(f).unwrap())
            .collect()
    };
    let t = notes("out");
    assert!(t.contains("id: a") && !t.contains("mnemonic"), "{t}");
    e.err(&["deck", "export", "me/p", "out"], "usage");
    e.ok(&["deck", "export", "me/p", "mine", "--include-personal"]);
    let t = notes("mine");
    assert!(t.contains("my mnemonic"), "{t}");

    e.ok(&["deck", "export", "me/p", "p.zip", "--include-personal"]);
    e.err(&["deck", "export", "me/p", "p.zip"], "usage");
    let zip = std::fs::read(e.dir().join("p.zip")).unwrap();
    assert!(zip.starts_with(b"PK"));
    e.ok(&["deck", "export", "me/p", "p.zip", "--force"]);

    // The export imports again as an update with nothing changed.
    let p = &e.ok(&["deck", "import", "p.zip", "--preview"])["preview"];
    assert_eq!(p["target"]["mode"], "update");
    assert_eq!(p["added"], Value::Array(vec![]));
    assert_eq!(p["updated"], Value::Array(vec![]));
    assert_eq!(strings(&p["unchanged"], "").len(), 3);

    e.err(&["deck", "export", "me/none", "none"], "not_found");
}

#[test]
fn stored_decks_change_archive_delete_and_undo() {
    let e = Env::new();
    assert_eq!(e.ok(&["deck", "create", "me/d", "D"])["deck"], "me/d");
    e.err(&["deck", "create", "me/d", "Again"], "invalid");
    e.err(&["deck", "create", "bad id", "X"], "invalid");

    e.err(&["deck", "edit", "me/d"], "usage");
    let v = e.ok(&[
        "deck",
        "edit",
        "me/d",
        "--title",
        "Dee",
        "--description",
        "about",
    ]);
    assert_eq!(
        (v["title"].as_str(), v["description"].as_str()),
        (Some("Dee"), Some("about"))
    );
    // An empty value removes an optional field.
    let v = e.ok(&["deck", "edit", "me/d", "--description", ""]);
    assert!(v.get("description").is_none_or(Value::is_null), "{v}");

    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: n, type: prompt_response, prompt: P, answer: A}",
    ]);
    let row = &e.ok(&["deck", "list"])[0];
    assert_eq!(
        (
            row["id"].as_str(),
            row["notes"].as_u64(),
            row["due"]["new"].as_u64()
        ),
        (Some("me/d"), Some(1), Some(1))
    );

    e.ok(&["deck", "archive", "me/d"]);
    assert_eq!(e.ok(&["deck", "list"]), Value::Array(vec![]));
    assert_eq!(
        e.ok(&["deck", "list", "--archived"])[0]["status"],
        "archived"
    );
    assert_eq!(
        e.ok(&["study"])["card"],
        Value::Null,
        "an archived deck leaves study"
    );
    e.ok(&["deck", "restore", "me/d"]);
    assert_eq!(e.ok(&["deck", "list"])[0]["status"], "live");

    e.err(&["deck", "delete", "me/d"], "usage");
    assert_eq!(strings(&e.ok(&["deck", "list"]), "id"), ["me/d"]);
    e.ok(&["deck", "delete", "me/d", "--yes"]);
    assert_eq!(e.ok(&["deck", "list", "--archived"]), Value::Array(vec![]));
    e.ok(&["undo"]);
    assert_eq!(strings(&e.ok(&["deck", "list"]), "id"), ["me/d"]);
    assert_eq!(e.ok(&["note", "show", "me/d:n"])["status"], "live");
}

#[test]
fn notes_come_from_a_file_stdin_or_inline() {
    let e = Env::new();
    e.ok(&["deck", "create", "me/d", "D"]);

    // A file: its media paths are relative to the file.
    e.write("src/assets/s.mp3", "sound");
    e.write(
        "src/n.yaml",
        "id: f\ntype: prompt_response\nprompt:\n  - html: P\n    media: [{kind: audio, src: assets/s.mp3}]\nanswer: A\n",
    );
    assert_eq!(
        e.ok(&["note", "add", "me/d", "src/n.yaml"])["cards"][0],
        "me/d:f:"
    );
    // The deck has the asset now, so a note naming it needs no file.
    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: g, type: prompt_response, prompt: [{html: P, media: [{kind: audio, src: assets/s.mp3}]}], answer: A}",
    ]);
    let msg = e.err(
        &[
            "note",
            "add",
            "me/d",
            "--note",
            "{id: h, type: prompt_response, prompt: [{html: P, media: [{kind: audio, src: assets/none.mp3}]}], answer: A}",
        ],
        "usage",
    );
    assert!(msg.contains("--assets-dir"), "{msg}");

    let o = e.run_in(
        "profile",
        &["note", "add", "me/d", "-", "--json"],
        Some("{type: cloze, text: 'A <span data-cloze=\"c1\">b</span> <span data-cloze=\"c2\">c</span>.'}"),
    );
    let v = json(&o);
    let key = v["key"].as_str().unwrap();
    assert!(key.starts_with("me/d:n-"), "{key}");
    assert_eq!(strings(&v["cards"], "").len(), 2);
    assert!(v["cards"][0].as_str().unwrap().ends_with(":c1"));

    e.err(&["note", "add", "me/d"], "usage");
    e.err(&["note", "add", "me/d", "--note", "  "], "usage");
    e.err(
        &[
            "note",
            "add",
            "me/none",
            "--note",
            "{type: prompt_response, prompt: P, answer: A}",
        ],
        "not_found",
    );
    let msg = e.err(
        &[
            "note",
            "add",
            "me/d",
            "--note",
            "{id: f, type: prompt_response, prompt: P, answer: A}",
        ],
        "invalid",
    );
    assert!(msg.contains("already exists"), "{msg}");
    let msg = e.err(
        &[
            "note",
            "add",
            "me/d",
            "--note",
            "notes:\n  - {id: x, type: prompt_response, prompt: P, answer: A}\n  - {id: y, type: prompt_response, prompt: P, answer: A}",
        ],
        "usage",
    );
    assert!(msg.contains("found 2"), "{msg}");
}

#[test]
fn note_edit_show_list_and_delete() {
    let e = Env::new();
    e.ok(&["deck", "create", "me/d", "D"]);
    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: a, type: prompt_response, prompt: P, answer: A, tags: [jlpt/n5]}",
    ]);
    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: b, type: prompt_response, prompt: P, answer: A, tags: [jlptx]}",
    ]);
    e.ok(&["note", "add", "me/d", "--note", "{id: c, type: cloze, text: 'x <span data-cloze=\"c1\">y</span> <span data-cloze=\"c2\">z</span>'}"]);

    // --set keeps the other fields.
    e.ok(&[
        "note",
        "edit",
        "me/d:a",
        "--set",
        "answer=New",
        "--set",
        "hint=H",
    ]);
    let n = &e.ok(&["note", "show", "me/d:a"]);
    assert_eq!(n["note"]["answer"][0]["html"], "New");
    assert_eq!(n["note"]["prompt"][0]["html"], "P");
    assert_eq!(n["note"]["tags"][0], "jlpt/n5");
    assert_eq!(strings(&n["cards"], "id"), ["me/d:a:"]);

    e.err(&["note", "edit", "me/d:a", "--set", "id=z"], "usage");
    e.err(&["note", "edit", "me/d:a", "--set", "noequals"], "usage");
    e.err(
        &[
            "note",
            "edit",
            "me/d:a",
            "--note",
            "{id: other, type: prompt_response, prompt: P, answer: A}",
        ],
        "usage",
    );
    let o = e.run(&[
        "note",
        "edit",
        "me/d:a",
        "--set",
        "answer=<div class=\"x\">A</div>",
        "--json",
    ]);
    error_of(&o, &[], "deck");
    // Positions would point into JSON the user never wrote.
    assert!(json(&o)["error"]["problems"][0].get("line").is_none());

    // A whole note: removing a cloze removes its card (never answered).
    let v = e.ok(&[
        "note",
        "edit",
        "me/d:c",
        "--note",
        "{type: cloze, text: 'x <span data-cloze=\"c1\">y</span> z'}",
    ]);
    assert_eq!(v["cards"]["deleted"][0], "me/d:c:c2");
    assert_eq!(
        strings(&e.ok(&["note", "show", "me/d:c"])["cards"], "id"),
        ["me/d:c:c1"]
    );

    // A tag includes its children, not other tags with the same start.
    let tagged = strings(&e.ok(&["note", "list", "me/d", "--tag", "jlpt"]), "note_id");
    assert_eq!(tagged, ["a"]);

    // An error stops at that note; the notes before it stay deleted.
    let msg = e.err(
        &["note", "delete", "me/d:a", "me/d:nope", "me/d:b"],
        "not_found",
    );
    assert!(msg.contains("Deleted me/d:a before this"), "{msg}");
    assert_eq!(e.ok(&["note", "show", "me/d:a"])["status"], "deleted");
    assert_eq!(e.ok(&["note", "show", "me/d:b"])["status"], "live");
    assert_eq!(
        strings(&e.ok(&["note", "list", "me/d"]), "note_id"),
        ["b", "c"]
    );
}

#[test]
fn answered_cards_are_archived_with_their_note() {
    let e = Env::new();
    abc(&e);
    e.ok(&["study", "--card", "me/p:a:", "--grade", "good"]);
    let v = e.ok(&["note", "archive", "me/p:a", "me/p:b"]);
    // DECK_DESIGN §11: answered cards are archived, others deleted.
    assert_eq!(v[0]["cards"]["archived"][0], "me/p:a:");
    assert_eq!(v[1]["cards"]["deleted"][0], "me/p:b:");
    assert_eq!(
        strings(&e.ok(&["note", "list", "me/p", "--archived"]), "status"),
        ["archived", "archived", "live"]
    );
    let all = e.ok(&["card", "list", "--archived"]);
    assert_eq!(card(&all, "me/p:a:")["status"], "archived");
    e.ok(&["note", "restore", "me/p:a"]);
    let rows = e.ok(&["card", "list"]);
    assert_eq!(card(&rows, "me/p:a:")["status"], "live");
    assert_eq!(e.ok(&["card", "history", "me/p:a:"])[0]["grade"], "good");
}

#[test]
fn text_lists_show_a_page_and_json_lists_all() {
    let e = Env::new();
    let notes: Vec<(String, String, String)> = (0..101)
        .map(|i| (format!("n{i:03}"), format!("P{i}"), format!("A{i}")))
        .collect();
    let refs: Vec<(&str, &str, &str)> = notes
        .iter()
        .map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str()))
        .collect();
    write_package(&e, "pkg", "P", &refs);
    e.ok(&["deck", "import", "pkg", "--yes"]);
    for (list, noun) in [
        (&["card", "list"][..], "cards"),
        (&["note", "list", "me/p"], "notes"),
    ] {
        assert_eq!(e.ok(list).as_array().unwrap().len(), 101, "{list:?}");
        let t = stdout(&e.run(list));
        // A header, 100 rows, and how to see the last one.
        assert_eq!(t.lines().count(), 102, "{t}");
        assert!(
            t.contains(&format!("1–100 of 101 {noun}. 1 more: --offset 100")),
            "{t}"
        );
        let mut next = list.to_vec();
        next.extend(["--offset", "100"]);
        assert_eq!(stdout(&e.run(&next)).lines().count(), 3);
    }
    e.err(&["card", "list", "--deck", "me/none"], "not_found");
    e.err(&["note", "list", "me/none"], "not_found");
}

#[test]
fn card_filters_and_schedule_changes() {
    let e = Env::new();
    abc(&e);
    e.ok(&[
        "note",
        "add",
        "me/p",
        "--note",
        "{id: z, type: cloze, text: 'Zeta <span data-cloze=\"c1\">x</span>'}",
    ]);

    assert_eq!(
        strings(&e.ok(&["card", "list", "--type", "cloze"]), "card_id"),
        ["me/p:z:c1"]
    );
    assert_eq!(
        strings(&e.ok(&["card", "list", "--text", "zeta"]), "card_id"),
        ["me/p:z:c1"]
    );
    assert_eq!(
        strings(&e.ok(&["card", "list", "--limit", "2"]), "card_id").len(),
        2
    );

    // A batch with an unknown card changes none of them.
    e.err(&["card", "suspend", "me/p:a:", "me/p:nope:"], "not_found");
    assert_eq!(
        e.ok(&["card", "list", "--state", "suspended"]),
        Value::Array(vec![])
    );
    assert_eq!(
        e.ok(&["card", "suspend", "me/p:a:"])["suspended"][0],
        "me/p:a:"
    );
    assert_eq!(
        strings(&e.ok(&["card", "list", "--state", "suspended"]), "card_id"),
        ["me/p:a:"]
    );
    assert_ne!(e.ok(&["study"])["card_id"], "me/p:a:");
    e.ok(&["card", "unsuspend", "me/p:a:"]);
    e.ok(&["card", "bury", "me/p:b:"]);
    assert_eq!(
        strings(&e.ok(&["card", "list", "--state", "buried"]), "card_id"),
        ["me/p:b:"]
    );
    e.ok(&["card", "unbury", "me/p:b:"]);
    assert_eq!(
        e.ok(&["card", "list", "--state", "buried"]),
        Value::Array(vec![])
    );

    // set-due: review cards due in N days, counted from today.
    e.ok(&["card", "set-due", "me/p:a:", "--days", "0"]);
    e.ok(&["card", "set-due", "me/p:b:", "--days", "3"]);
    let rows = e.ok(&["card", "list", "--state", "review"]);
    let day = |id| card(&rows, id)["due"]["day"].as_i64().unwrap();
    assert_eq!(day("me/p:b:") - day("me/p:a:"), 3);
    assert_eq!(
        strings(&e.ok(&["card", "list", "--state", "due"]), "card_id"),
        ["me/p:a:"]
    );
    for bad in ["x", "3-", "-1", "1 - 2", "99999999"] {
        e.err(&["card", "set-due", "me/p:a:", "--days", bad], "usage");
    }
    // `!` also sets the interval to the delay; a reversed range is the
    // same range, as in Anki.
    e.ok(&["card", "set-due", "me/p:b:", "--days", "5!"]);
    let rows = e.ok(&["card", "list", "--state", "review"]);
    assert_eq!(card(&rows, "me/p:b:")["interval_days"], 5, "{rows}");
    e.ok(&[
        "card",
        "set-due",
        "me/p:b:",
        "--days",
        "4",
        "--reset-interval",
    ]);
    let rows = e.ok(&["card", "list", "--state", "review"]);
    assert_eq!(card(&rows, "me/p:b:")["interval_days"], 4, "{rows}");
    let today = day("me/p:a:");
    e.ok(&["card", "set-due", "me/p:b:", "--days", "9-8"]);
    let rows = e.ok(&["card", "list", "--state", "review"]);
    let b_day = card(&rows, "me/p:b:")["due"]["day"].as_i64().unwrap();
    assert!((today + 8..=today + 9).contains(&b_day), "{rows}");

    // delete-history: only with --yes; the card is new, with no answers.
    e.ok(&["study", "--card", "me/p:z:c1", "--grade", "good"]);
    e.err(&["card", "delete-history", "me/p:z:c1"], "usage");
    assert_eq!(e.ok(&["card", "history", "me/p:z:c1"])[0]["grade"], "good");
    e.err(
        &["card", "delete-history", "me/p:nope:", "--yes"],
        "not_found",
    );
    e.ok(&["card", "delete-history", "me/p:z:c1", "--yes"]);
    assert_eq!(
        e.ok(&["card", "history", "me/p:z:c1"]),
        Value::Array(vec![])
    );
    let rows = e.ok(&["card", "list", "--state", "new"]);
    assert_eq!(card(&rows, "me/p:z:c1")["due"]["kind"], "new");

    // forget: new again, at the end of the new cards; history stays.
    e.ok(&["study", "--card", "me/p:a:", "--grade", "again"]);
    e.ok(&["card", "forget", "me/p:a:"]);
    let rows = e.ok(&["card", "list", "--state", "new"]);
    assert_eq!(card(&rows, "me/p:a:")["due"]["kind"], "new");
    assert_eq!(card(&rows, "me/p:a:")["reps"], 1, "{rows}");
    assert_eq!(e.ok(&["card", "history", "me/p:a:"])[0]["grade"], "again");
    // --reset-counts also sets the answer count to 0.
    e.ok(&["card", "forget", "me/p:a:", "--reset-counts"]);
    let rows = e.ok(&["card", "list", "--state", "new"]);
    assert_eq!(card(&rows, "me/p:a:")["reps"], 0, "{rows}");

    // reposition: the given positions, in the cards' current order (as
    // in Anki), not the order of the arguments.
    e.ok(&[
        "card",
        "reposition",
        "me/p:z:c1",
        "me/p:c:",
        "--start",
        "100",
        "--step",
        "10",
    ]);
    let rows = e.ok(&["card", "list", "--state", "new"]);
    let pos = |id| card(&rows, id)["due"]["position"].as_u64().unwrap();
    assert_eq!((pos("me/p:c:"), pos("me/p:z:c1")), (100, 110));

    // show: the front hides the answer; the back has it.
    let front = e.ok(&["card", "show", "me/p:c:"]);
    assert!(front["text"].as_str().unwrap().contains("PC"));
    assert!(!front["text"].as_str().unwrap().contains("AC"));
    let back = e.ok(&["card", "show", "me/p:c:", "--back"]);
    assert!(back["text"].as_str().unwrap().contains("AC"));
    e.err(&["card", "show", "me/p:nope:"], "not_found");
    assert_eq!(e.ok(&["card", "history", "me/p:c:"]), Value::Array(vec![]));
}

#[test]
fn study_one_card_at_a_time() {
    let e = Env::new();
    e.ok(&["deck", "create", "me/d", "D"]);
    // Nothing due: a null card, success.
    let v = e.ok(&["study"]);
    assert_eq!(
        (v["card"].clone(), v["counts"]["new"].as_u64()),
        (Value::Null, Some(0))
    );
    e.err(&["study", "--grade", "good"], "nothing_due");

    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: a, type: prompt_response, prompt: Pa, answer: Aa}",
    ]);
    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: b, type: prompt_response, prompt: Pb, answer: Ab, hint: Hb}",
    ]);
    // An unknown deck is an error, as in `card list --deck`; nothing is
    // answered.
    for args in [
        &["study", "--deck", "me/none"][..],
        &[
            "study", "--deck", "me/d", "--deck", "me/none", "--grade", "good",
        ],
    ] {
        let msg = e.err(args, "not_found");
        assert!(msg.contains("me/none"), "{msg}");
    }
    let v = e.ok(&["study"]);
    assert_eq!(v["card_id"], "me/d:a:");
    assert_eq!(v["counts"]["new"], 2);
    assert!(v.get("back").is_none());
    assert!(!v["front"].as_str().unwrap().contains("Aa"));

    // Without --card, --grade answers the next card.
    let r = e.ok(&["study", "--grade", "easy"]);
    assert_eq!(r["card_id"], "me/d:a:");
    assert_eq!(r["schedule"]["phase"], "review");
    // The agent pair: the hint is open, the back has the answer.
    let v = e.ok(&["study", "--show-back"]);
    assert_eq!(v["card_id"], "me/d:b:");
    assert!(v["front"].as_str().unwrap().contains("Hb"));
    assert!(v["back"].as_str().unwrap().contains("Ab"));
    e.err(
        &["study", "--card", "me/d:nope:", "--grade", "good"],
        "not_found",
    );
    e.err(&["study", "--card", "me/d:nope:"], "not_found");
    // Text without a terminal prints one card and how to grade it.
    let t = stdout(&e.run(&["study"]));
    assert!(t.contains("me/d:b:") && t.contains("--grade"), "{t}");
}

#[test]
fn tags_change_on_notes_and_rename_with_children() {
    let e = Env::new();
    abc(&e);
    e.ok(&[
        "tags", "add", "--note", "me/p:a", "--note", "me/p:b", "jlpt/n5",
    ]);
    e.ok(&["tags", "add", "--note", "me/p:c", "jlpt"]);
    let t = e.ok(&["tags"]);
    assert_eq!(strings(&t, "tag"), ["jlpt", "jlpt/n5"]);
    assert_eq!(t[1]["notes"], 2);

    let v = e.ok(&["tags", "rename", "jlpt", "jp/jlpt"]);
    assert_eq!(v["notes"], 3);
    assert_eq!(
        strings(&e.ok(&["tags", "list"]), "tag"),
        ["jp/jlpt", "jp/jlpt/n5"]
    );
    e.ok(&["tags", "remove", "--note", "me/p:a", "jp/jlpt/n5"]);
    assert_eq!(
        e.ok(&["note", "show", "me/p:a"])["note"]["tags"],
        Value::Null
    );
    assert_eq!(
        e.ok(&["note", "show", "me/p:b"])["note"]["tags"][0],
        "jp/jlpt/n5"
    );

    for bad in ["a b", "a//b", "a/"] {
        e.err(&["tags", "add", "--note", "me/p:b", bad], "invalid");
    }
    assert_eq!(
        e.ok(&["note", "show", "me/p:b"])["note"]["tags"],
        serde_json::json!(["jp/jlpt/n5"])
    );
    e.err(&["tags", "add", "--note", "me/p:none", "x"], "not_found");
}

#[test]
fn stats_count_cards_and_todays_answers() {
    let e = Env::new();
    abc(&e);
    e.ok(&["deck", "create", "me/o", "O"]);
    e.ok(&[
        "note",
        "add",
        "me/o",
        "--note",
        "{id: x, type: prompt_response, prompt: P, answer: A}",
    ]);
    e.ok(&["study", "--card", "me/p:a:", "--grade", "good"]);
    let s = e.ok(&["stats"]);
    assert_eq!(
        (s["total_cards"].as_u64(), s["reviews_today"].as_u64()),
        (Some(4), Some(1))
    );
    let s = e.ok(&["stats", "--deck", "me/o", "--days", "7"]);
    assert_eq!(
        (s["total_cards"].as_u64(), s["reviews_today"].as_u64()),
        (Some(1), Some(0))
    );
    assert_eq!(s["forecast"].as_array().unwrap().len(), 7);
    // An unknown deck is an error, as in `card list --deck`, not zeros.
    let msg = e.err(
        &["stats", "--deck", "me/o", "--deck", "me/none"],
        "not_found",
    );
    assert!(msg.contains("me/none"), "{msg}");
}

#[test]
fn stats_show_the_streak_all_reviews_and_the_heatmap() {
    let e = Env::new();
    abc(&e);
    let text = |e: &Env| {
        let o = e.run(&["stats"]);
        assert!(o.status.success());
        String::from_utf8(o.stdout).unwrap()
    };
    // Before the first review: a zero streak and no heatmap.
    let t = text(&e);
    assert!(
        t.contains("Streak       0 days\nReviews      0 reviews in all\n"),
        "{t}"
    );
    assert!(!t.contains("weeks"), "{t}");
    let s = e.ok(&["stats"]);
    assert_eq!(
        (s["streak_days"].as_u64(), s["total_reviews"].as_u64()),
        (Some(0), Some(0))
    );

    e.ok(&["study", "--card", "me/p:a:", "--grade", "good"]);
    e.ok(&["study", "--card", "me/p:b:", "--grade", "again"]);
    let s = e.ok(&["stats"]);
    assert_eq!(
        (s["streak_days"].as_u64(), s["total_reviews"].as_u64()),
        (Some(1), Some(2))
    );
    let days = s["reviews_per_day"].as_array().unwrap();
    assert_eq!(days.len(), 365);
    let today = &days[364];
    assert_eq!(today["reviews"], 2);
    assert!(days[..364].iter().all(|d| d["reviews"] == 0));
    let day = |i: usize| days[i]["day"].as_i64().unwrap();
    assert_eq!(day(364) - day(0), 364);

    // Text: the streak, the total, and 22 weeks, today the busiest (`█`)
    // at the end of its row; no escape codes in a pipe.
    let t = text(&e);
    assert!(
        t.contains("Streak       1 day\nReviews      2 reviews in all\n"),
        "{t}"
    );
    assert!(!t.contains('\x1b'), "{t}");
    let rows: Vec<&str> = t
        .lines()
        .skip_while(|l| *l != "Last 22 weeks")
        .skip(1)
        .take(7)
        .collect();
    assert_eq!(rows.len(), 7, "{t}");
    // Day 0 (1970-01-01) was a Thursday; Monday is the first row.
    let row = (day(364) + 3).rem_euclid(7) as usize;
    for (r, line) in rows.iter().enumerate() {
        let cells: Vec<&str> = line.split_whitespace().skip(1).collect();
        let want = if r <= row { 22 } else { 21 };
        assert_eq!(cells.len(), want, "{line}");
        assert_eq!(cells.last() == Some(&"█"), r == row, "{line}");
        assert!(
            cells[..cells.len() - usize::from(r == row)]
                .iter()
                .all(|c| *c == "·"),
            "{line}"
        );
    }
    assert!(t.trim_end().ends_with("Less · ░ ▒ ▓ █ More"), "{t}");
}

#[test]
fn settings_reject_unknown_and_protected_keys() {
    let e = Env::new();
    e.ok(&["deck", "create", "me/d", "D"]);
    e.ok(&["deck", "create", "me/e", "E"]);
    for bad in [
        "id=other",
        "fsrs_parameters=[]",
        "new_per_dya=5",
        "new_per_day=lots",
        "noequals",
    ] {
        e.err(&["settings", "set", "--deck", "me/d", bad], "usage");
    }
    let p = e.ok(&[
        "settings",
        "set",
        "--deck",
        "me/d",
        "new_per_day=7",
        "order.new_gather=random_cards",
    ]);
    assert_eq!(
        (p["id"].as_str(), p["preset"]["new_per_day"].as_u64()),
        (Some("default"), Some(7))
    );
    // The preset is shared: the other deck has the change too.
    let q = e.ok(&["settings", "show", "--deck", "me/e"]);
    assert_eq!(q["preset"]["new_per_day"], 7);
    assert_eq!(q["preset"]["order"]["new_gather"], "random_cards");
    // Its own preset separates it.
    e.ok(&["deck", "edit", "me/e", "--preset", "mine"]);
    e.ok(&["settings", "set", "--deck", "me/e", "new_per_day=3"]);
    assert_eq!(
        e.ok(&["settings", "show", "--deck", "me/d"])["preset"]["new_per_day"],
        7
    );

    let u = e.ok(&[
        "settings",
        "set",
        "timezone=Europe/Berlin",
        "day_start_hour=4",
        "typed_answers=false",
    ]);
    assert_eq!(u["settings"]["timezone"], "Europe/Berlin");
    let u = e.ok(&["settings"]);
    assert_eq!(
        (
            u["settings"]["day_start_hour"].as_u64(),
            u["typed_answers"].as_bool()
        ),
        (Some(4), Some(false))
    );
    e.err(&["settings", "set", "nope=1"], "usage");
    e.err(&["settings", "set", "day_start_hour=late"], "usage");
    e.err(&["settings", "show", "--deck", "me/none"], "not_found");
}

#[test]
fn undo_reverts_the_last_change_only() {
    let e = Env::new();
    e.err(&["undo"], "nothing_to_undo");
    e.ok(&["deck", "create", "me/d", "D"]);
    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: a, type: prompt_response, prompt: P, answer: B}",
    ]);
    e.ok(&["note", "edit", "me/d:a", "--set", "answer=C"]);
    assert_eq!(e.ok(&["undo"])["undone"], "Edit note");
    assert_eq!(answer_html(&e, "me/d:a"), "B");
    e.ok(&["study", "--card", "me/d:a:", "--grade", "good"]);
    e.ok(&["undo"]);
    let h = e.ok(&["card", "history", "me/d:a:"]);
    assert!(
        h.as_array().unwrap().iter().all(|a| a["live"] == false),
        "{h}"
    );
    assert_eq!(
        e.ok(&["study"])["card_id"],
        "me/d:a:",
        "the card is new again"
    );
}

#[test]
fn optimize_needs_enough_history() {
    let e = Env::new();
    e.ok(&["deck", "create", "me/d", "D"]);
    let msg = e.err(&["optimize", "me/d"], "scheduler");
    assert!(msg.contains("400"), "{msg}");
    e.err(&["optimize", "me/none"], "not_found");
}

#[test]
fn help_shows_topics_and_commands() {
    let e = Env::new();
    let names = strings(&e.ok(&["help"])["topics"], "name");
    assert!(names.contains(&"cloze".to_string()), "{names:?}");
    let t = e.ok(&["help", "cloze"]);
    assert!(t["text"].as_str().unwrap().contains("data-cloze"));
    let c = e.ok(&["help", "deck", "import"]);
    assert!(
        c["text"]
            .as_str()
            .unwrap()
            .contains("Usage: inza deck import")
    );
    // The JSON Schemas of DECK_DESIGN §11 (Authoring help) for editors.
    let d = e.ok(&["deck", "schema", "deck"]);
    assert_eq!(d["required"], serde_json::json!(["format", "id", "title"]));
    let n = json(&e.run(&["deck", "schema", "notes"]));
    assert!(n["$schema"].as_str().unwrap().contains("2020-12"), "{n}");
    let msg = e.err(&["help", "nonsense"], "usage");
    assert!(msg.contains("cloze"), "{msg}");
    // The help commands need no profile.
    assert!(!e.profile_dir("profile").exists());
    let o = e.run(&["--help"]);
    assert!(o.status.success() && stdout(&o).contains("Exit status"));
}

#[test]
fn account_commands_without_a_server() {
    let e = Env::new();
    let s = e.ok(&["status"]);
    assert_eq!(
        (s["signed_in"].as_bool(), s["server"].clone()),
        (Some(false), Value::Null)
    );
    assert_eq!(s["unsent_changes"], 0);
    e.ok(&["deck", "create", "me/d", "D"]);
    assert_eq!(e.ok(&["status"])["unsent_changes"], 1);

    let msg = e.err(&["sync"], "usage");
    assert!(msg.contains("inza login --server"), "{msg}");
    e.err(&["--server", "http://127.0.0.1:18299", "sync"], "auth");
    e.err(&["--server", "notaurl", "status"], "usage");
    e.err(&["--server", "notaurl", "login"], "usage");
    assert_eq!(e.ok(&["logout"])["signed_out"], true);
    e.err(&["conflicts", "resolve", "abc"], "not_found");
    assert_eq!(
        e.ok(&["conflicts"]),
        serde_json::json!({"conflicts": [], "rejected": []})
    );
}

#[test]
fn deck_content_cannot_send_escape_sequences_to_the_terminal() {
    let e = Env::new();
    e.ok(&["deck", "create", "me/d", "T\u{1b}[31mred"]);
    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: a, type: prompt_response, prompt: \"x \\e]0;title\\a y\", answer: A, tags: [\"t\\e[2Jz\"]}",
    ]);
    for args in [
        &["deck", "list"][..],
        &["note", "list", "me/d"],
        &["note", "show", "me/d:a"],
        &["card", "list"],
        &["card", "show", "me/d:a:"],
        &["tags"],
        &["study"],
    ] {
        let o = e.run(args);
        assert!(o.status.success(), "{args:?}");
        let bad = o.stdout.iter().any(|b| *b == 0x1b || *b == 0x07);
        assert!(
            !bad,
            "{args:?} printed a control character: {:?}",
            stdout(&o)
        );
    }
    // JSON keeps the content as it is, escaped by JSON.
    let v = e.ok(&["note", "show", "me/d:a"]);
    assert_eq!(v["note"]["tags"][0], "t\u{1b}[2Jz");
}
