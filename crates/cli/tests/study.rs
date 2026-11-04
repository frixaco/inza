//! `inza` on a pseudo-terminal: the interactive study session (reveal,
//! grade, and the session keys b, s, u at the front and after the
//! reveal), the import question, and text styles.

#![cfg(unix)]

mod common;

use common::pty::Pty;
use common::{Env, strings};

fn study(e: &Env) -> Pty {
    Pty::spawn(e.command("profile", &["study"]))
}

fn deck(e: &Env, notes: &[&str]) {
    e.ok(&["deck", "create", "me/d", "D"]);
    for n in notes {
        e.ok(&["note", "add", "me/d", "--note", n]);
    }
}

fn state(e: &Env, card: &str) -> (String, bool, bool) {
    let rows = e.ok(&["card", "list", "--archived"]);
    let r = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["card_id"] == card)
        .unwrap();
    (
        r["phase"].as_str().unwrap().to_string(),
        r["suspended"].as_bool().unwrap(),
        r["buried"].as_bool().unwrap(),
    )
}

#[test]
fn session_keys_work_at_the_front_and_after_the_reveal() {
    let e = Env::new();
    deck(
        &e,
        &[
            "{id: a, type: prompt_response, prompt: Pa, answer: Aa}",
            "{id: b, type: prompt_response, prompt: Pb, answer: Ab}",
            "{id: c, type: prompt_response, prompt: Pc, answer: Ac}",
            "{id: d, type: prompt_response, prompt: Pd, answer: Ad, hint: Hd}",
        ],
    );
    let mut t = study(&e);
    // a: buried from the front, without a reveal.
    let front = t.expect("show the answer");
    assert!(front.contains("Pa") && !front.contains("Aa"), "{front}");
    t.line("b");
    assert!(!t.expect("Buried until tomorrow.").contains("Aa"));
    // b: revealed and graded Good.
    t.expect("Pb");
    t.expect("show the answer");
    t.line("");
    let back = t.expect("q quit:");
    assert!(back.contains("Ab") && back.contains("3 Good"), "{back}");
    t.line("3");
    t.expect("Good · due");
    // c: `u` at the front undoes the answer of b, which comes back.
    t.expect("Pc");
    t.expect("show the answer");
    t.line("u");
    t.expect("Undone");
    t.expect("Pb");
    // b: suspended from the front.
    t.expect("show the answer");
    t.line("s");
    t.expect("Suspended.");
    // c: suspended after the reveal; then u undoes that suspend.
    t.expect("Pc");
    t.expect("show the answer");
    t.line("");
    t.expect("q quit:");
    t.line("s");
    t.expect("Suspended.");
    t.expect("show the answer");
    t.line("u");
    t.expect("Undone");
    // c again: an unknown key after the reveal asks again.
    t.expect("Pc");
    t.expect("show the answer");
    t.line("");
    t.expect("q quit:");
    t.line("x");
    t.expect("Press 1–4");
    t.line("q");
    t.expect("0 cards studied.");
    assert_eq!(t.wait(), Some(0));

    assert_eq!(state(&e, "me/d:a:"), ("new".into(), false, true));
    assert_eq!(state(&e, "me/d:b:"), ("new".into(), true, false));
    assert_eq!(state(&e, "me/d:c:"), ("new".into(), false, false));
    // The undone answer of b is in its history as undone.
    let h = e.ok(&["card", "history", "me/d:b:"]);
    assert_eq!(h[0]["live"], false);
    // `u` never undoes a change from before the session.
    let mut t = study(&e);
    t.expect("Pc");
    t.expect("show the answer");
    t.line("u");
    t.expect("Nothing to undo in this session.");
    t.line("q");
    assert_eq!(t.wait(), Some(0));
    assert_eq!(state(&e, "me/d:b:"), ("new".into(), true, false));
}

#[test]
fn hints_and_typed_answers() {
    let e = Env::new();
    deck(
        &e,
        &[
            "{id: h, type: prompt_response, prompt: Ph, answer: Ah, hint: Hint-h}",
            "{id: t, type: prompt_response, prompt: Pt, answer: Tisch, typed: Tisch, hint: Hint-t}",
        ],
    );
    let mut t = study(&e);
    let front = t.expect("h hint");
    assert!(!front.contains("Hint-h"), "the hint starts closed: {front}");
    t.line("h");
    t.expect("Hint-h");
    t.expect("show the answer");
    t.line("");
    t.expect("q quit:");
    t.line("4");
    // A typed answer: Enter alone opens the hint; `b` is text, not bury.
    t.expect("Type the answer");
    t.line("");
    t.expect("Hint-t");
    t.expect("Type the answer");
    t.line("b");
    let back = t.expect("q quit:");
    assert!(
        back.contains("Typed: b  (wrong)") && back.contains("Expected: Tisch"),
        "{back}"
    );
    t.line("q");
    t.expect("1 card studied.");
    assert_eq!(t.wait(), Some(0));
    assert_eq!(state(&e, "me/d:t:"), ("new".into(), false, false));
    assert_eq!(state(&e, "me/d:h:").0, "review");
}

#[test]
fn end_of_input_ends_the_session() {
    let e = Env::new();
    deck(
        &e,
        &["{id: a, type: prompt_response, prompt: Pa, answer: Aa}"],
    );
    let mut t = study(&e);
    t.expect("show the answer");
    t.line("");
    t.expect("q quit:");
    t.line("1");
    t.expect("Again · due");
    // Ctrl-D at the next prompt.
    t.expect("show the answer");
    t.eof();
    t.expect("1 card studied.");
    assert_eq!(t.wait(), Some(0));
    assert_eq!(e.ok(&["card", "history", "me/d:a:"])[0]["grade"], "again");
}

#[test]
fn ctrl_c_ends_the_session_and_keeps_the_answers() {
    let e = Env::new();
    deck(
        &e,
        &[
            "{id: a, type: prompt_response, prompt: Pa, answer: Aa}",
            "{id: b, type: prompt_response, prompt: Pb, answer: Ab}",
        ],
    );
    let mut t = study(&e);
    t.expect("show the answer");
    t.line("");
    t.expect("q quit:");
    t.line("3");
    t.expect("Good · due");
    // Ctrl-C at the grade prompt of the second card.
    t.expect("show the answer");
    t.line("");
    t.expect("q quit:");
    t.interrupt();
    assert_eq!(t.wait(), None, "the interrupt ends the process");
    // The first answer is kept, the second card is unanswered, and the
    // store works.
    assert_eq!(e.ok(&["stats"])["reviews_today"], 1);
    assert_eq!(e.ok(&["card", "history", "me/d:b:"]), serde_json::json!([]));
    assert_eq!(e.ok(&["study"])["card_id"], "me/d:b:");
}

#[test]
fn a_terminal_that_closes_ends_the_session_and_keeps_the_answers() {
    let e = Env::new();
    deck(
        &e,
        &[
            "{id: a, type: prompt_response, prompt: Pa, answer: Aa}",
            "{id: b, type: prompt_response, prompt: Pb, answer: Ab}",
        ],
    );
    let mut t = study(&e);
    t.expect("show the answer");
    t.line("");
    t.expect("q quit:");
    t.line("3");
    t.expect("Good · due");
    // The window closes at the grade prompt of the second card.
    t.expect("show the answer");
    t.line("");
    t.expect("q quit:");
    // Not a panic (101): the output that is left cannot be written.
    assert_eq!(t.hangup(), Some(1));
    assert_eq!(e.ok(&["stats"])["reviews_today"], 1);
    assert_eq!(e.ok(&["card", "history", "me/d:b:"]), serde_json::json!([]));

    // The same at the question of an import.
    e.write("pkg/deck.yaml", "format: open-deck\nid: me/i\ntitle: I\n");
    e.write(
        "pkg/notes/n.yaml",
        "notes:\n  - {id: a, type: prompt_response, prompt: P, answer: A}\n",
    );
    let mut t = Pty::spawn(e.command("profile", &["deck", "import", "pkg"]));
    t.expect("Apply this import? [y/N]");
    assert_eq!(t.hangup(), Some(1));
    assert_eq!(strings(&e.ok(&["deck", "list"]), "id"), ["me/d"]);
}

#[test]
fn undo_in_a_session_never_takes_back_another_commands_change() {
    let e = Env::new();
    deck(
        &e,
        &[
            "{id: a, type: prompt_response, prompt: Pa, answer: Aa}",
            "{id: b, type: prompt_response, prompt: Pb, answer: Ab}",
        ],
    );
    let mut t = study(&e);
    t.expect("show the answer");
    t.line("");
    t.expect("q quit:");
    t.line("3");
    t.expect("Good · due");
    t.expect("show the answer");
    // An agent adds a note while the session waits.
    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: c, type: prompt_response, prompt: Pc, answer: Ac}",
    ]);
    t.line("u");
    t.expect("Not undone: another command changed this profile");
    t.line("u");
    t.expect("Nothing to undo in this session.");
    t.line("q");
    assert_eq!(t.wait(), Some(0));
    assert_eq!(strings(&e.ok(&["note", "list", "me/d"]), "key").len(), 3);
    assert_eq!(e.ok(&["stats"])["reviews_today"], 1);
}

#[test]
fn import_asks_at_a_terminal() {
    let e = Env::new();
    e.ok(&["deck", "new", "d", "--id", "me/d"]);
    // No is the default.
    let mut t = Pty::spawn(e.command("profile", &["deck", "import", "d"]));
    let preview = t.expect("Apply this import? [y/N]");
    assert!(preview.contains("as a new deck me/d"), "{preview}");
    t.line("");
    t.expect("Nothing changed.");
    assert_eq!(t.wait(), Some(0));
    assert_eq!(e.ok(&["deck", "list"]), serde_json::json!([]));

    let mut t = Pty::spawn(e.command("profile", &["deck", "import", "d"]));
    t.expect("[y/N]");
    t.line("y");
    t.expect("Imported me/d");
    assert_eq!(t.wait(), Some(0));
    assert_eq!(strings(&e.ok(&["deck", "list"]), "id"), ["me/d"]);
}

#[test]
fn styles_only_on_a_terminal_without_no_color() {
    let e = Env::new();
    e.ok(&["deck", "create", "me/d", "D"]);
    let text = |env: &[(&str, &str)]| {
        let mut c = e.command("profile", &["deck", "list"]);
        c.envs(env.iter().copied());
        let mut t = Pty::spawn(c);
        let out = t.expect("0 / 0 / 0");
        assert_eq!(t.wait(), Some(0));
        out
    };
    let styled = text(&[("TERM", "xterm")]);
    assert!(styled.contains("\x1b[2mDECK"), "{styled:?}");
    for env in [
        &[("TERM", "xterm"), ("NO_COLOR", "1")][..],
        &[("TERM", "dumb")],
    ] {
        let plain = text(env);
        assert!(
            plain.contains("DECK") && !plain.contains('\x1b'),
            "{env:?}: {plain:?}"
        );
    }
    // Not a terminal: plain.
    let o = e.run(&["deck", "list"]);
    assert!(!o.stdout.is_empty() && !o.stdout.contains(&0x1b));

    // The grades in their colors (design system, GradeBar): Again red,
    // Hard yellow, Good green and bold, Easy blue.
    e.ok(&[
        "note",
        "add",
        "me/d",
        "--note",
        "{id: a, type: prompt_response, prompt: P, answer: A}",
    ]);
    let mut c = e.command("profile", &["study"]);
    c.env("TERM", "xterm");
    let mut t = Pty::spawn(c);
    t.expect("show the answer");
    t.line("");
    let grades = t.expect("q quit:");
    for g in [
        "\x1b[31m1 Again ",
        "\x1b[33m2 Hard ",
        "\x1b[1;32m3 Good ",
        "\x1b[34m4 Easy ",
    ] {
        assert!(grades.contains(g), "{g:?} in {grades:?}");
    }
    t.line("q");
    assert_eq!(t.wait(), Some(0));
}
