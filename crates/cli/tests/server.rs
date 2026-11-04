//! `inza` against a real server: sign-in through the development issuer,
//! sync between two profiles of one account, conflicts, and media.
//!
//! These tests need a running server with `DEV_ISSUER=1` (Postgres and
//! S3-compatible storage behind it), so they are ignored by default. One
//! script starts the stack, runs them, and removes the stack:
//!
//! ```text
//! crates/cli/tests/server.sh
//! ```
//!
//! On a server that runs already:
//! `INZA_TEST_SERVER=URL cargo test -p inza-cli --test server -- --ignored`.
//! Each test signs in as a new account, so the tests run in parallel and
//! again on the same server.

mod common;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};

use common::proxy::{Fault, Proxy};
use common::{Env, json, stdout, strings};
use serde_json::Value;

fn server() -> String {
    std::env::var("INZA_TEST_SERVER").expect(
        "set INZA_TEST_SERVER to the URL of a server with DEV_ISSUER=1, or run crates/cli/tests/server.sh",
    )
}

/// A new account name.
fn account(name: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    format!(
        "cli-{name}-{t}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    )
}

/// Signs the profiles in to one new account.
fn sign_in(e: &Env, profiles: &[&str], name: &str) -> String {
    let acc = account(name);
    sign_in_as(e, &server(), profiles, &acc);
    acc
}

/// Signs the profiles in to `acc` on `url`.
fn sign_in_as(e: &Env, url: &str, profiles: &[&str], acc: &str) {
    for p in profiles {
        let o = e.run_in(
            p,
            &["login", "--server", url, "--account", acc, "--json"],
            None,
        );
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stderr).contains("Local mode"));
        assert_eq!(json(&o)["account"], acc);
    }
}

fn sync(e: &Env, profile: &str) -> Value {
    let v = e.ok_in(profile, &["sync", "--media", "none"]);
    assert_eq!(v["up_to_date"], true, "{v}");
    assert_eq!(v["unsent_changes"], 0, "{v}");
    v
}

fn note_field(e: &Env, profile: &str, key: &str, field: &str) -> Value {
    e.ok_in(profile, &["note", "show", key])["note"][field][0]["html"].clone()
}

#[test]
#[ignore = "needs a server: INZA_TEST_SERVER (see the file comment)"]
fn changes_sync_between_two_profiles_of_one_account() {
    let e = Env::new();
    let acc = sign_in(&e, &["a", "b"], "sync");
    let s = e.ok_in("a", &["status"]);
    assert_eq!(
        (s["account"].as_str(), s["signed_in"].as_bool()),
        (Some(acc.as_str()), Some(true))
    );
    assert_eq!(s["server"], server().as_str());

    e.ok_in("a", &["deck", "create", "me/d", "D"]);
    for n in ["a", "b"] {
        let note = format!("{{id: {n}, type: prompt_response, prompt: P{n}, answer: A{n}}}");
        e.ok_in("a", &["note", "add", "me/d", "--note", &note]);
    }
    e.ok_in("a", &["tags", "add", "--note", "me/d:a", "jlpt/n5"]);
    e.ok_in("a", &["settings", "set", "--deck", "me/d", "new_per_day=7"]);
    e.ok_in("a", &["settings", "set", "timezone=Asia/Tashkent"]);
    e.ok_in("a", &["study", "--card", "me/d:a:", "--grade", "good"]);
    assert!(
        e.ok_in("a", &["status"])["unsent_changes"]
            .as_u64()
            .unwrap()
            >= 6
    );
    sync(&e, "a");
    assert_eq!(e.ok_in("a", &["status"])["unsent_changes"], 0);

    // b gets the notes, tags, settings, and the review with its schedule.
    sync(&e, "b");
    assert_eq!(
        strings(&e.ok_in("b", &["note", "list", "me/d"]), "note_id"),
        ["a", "b"]
    );
    assert_eq!(
        e.ok_in("b", &["note", "show", "me/d:a"])["note"]["tags"][0],
        "jlpt/n5"
    );
    assert_eq!(
        e.ok_in("b", &["settings", "show", "--deck", "me/d"])["preset"]["new_per_day"],
        7
    );
    assert_eq!(
        e.ok_in("b", &["settings"])["settings"]["timezone"],
        "Asia/Tashkent"
    );
    let h = e.ok_in("b", &["card", "history", "me/d:a:"]);
    assert_eq!(h[0]["grade"], "good");
    let rows = e.ok_in("b", &["card", "list"]);
    let a = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["card_id"] == "me/d:a:")
        .unwrap();
    assert_eq!(a["phase"], "learning");

    // Changes on b reach a; edits to different notes merge.
    e.ok_in("b", &["note", "edit", "me/d:a", "--set", "answer=from b"]);
    e.ok_in("b", &["note", "delete", "me/d:b"]);
    e.ok_in("a", &["deck", "edit", "me/d", "--title", "Dee"]);
    sync(&e, "b");
    let v = sync(&e, "a");
    assert_eq!(v["open_conflicts"], 0);
    assert_eq!(note_field(&e, "a", "me/d:a", "answer"), "from b");
    assert_eq!(
        e.ok_in("a", &["note", "show", "me/d:b"])["status"],
        "deleted"
    );
    sync(&e, "b");
    assert_eq!(e.ok_in("b", &["deck", "list"])[0]["title"], "Dee");

    // Nothing new: one round.
    assert_eq!(sync(&e, "a")["rounds"], 1);

    // Another account sees none of it.
    sign_in(&e, &["c"], "other");
    sync(&e, "c");
    assert_eq!(e.ok_in("c", &["deck", "list"]), Value::Array(vec![]));

    // A token the server refuses, with no way to refresh it: an auth error,
    // and the change stays queued.
    e.ok_in("a", &["note", "edit", "me/d:a", "--set", "answer=queued"]);
    let mut c = e.config("a");
    c["token"] = serde_json::json!({"access_token": "garbage"});
    e.set_config("a", &c);
    let msg = e.err_in("a", &["sync"], "auth");
    assert!(msg.contains("inza login"), "{msg}");
    assert_eq!(e.ok_in("a", &["status"])["unsent_changes"], 1);
    // After a new sign-in, it syncs.
    e.ok_in("a", &["login", "--account", &acc]);
    sync(&e, "a");
    sync(&e, "b");
    assert_eq!(note_field(&e, "b", "me/d:a", "answer"), "queued");
}

#[test]
#[ignore = "needs a server: INZA_TEST_SERVER (see the file comment)"]
fn conflicts_are_listed_and_resolved() {
    let e = Env::new();
    sign_in(&e, &["a", "b"], "conflicts");
    e.ok_in("a", &["deck", "create", "me/d", "D"]);
    e.ok_in(
        "a",
        &[
            "note",
            "add",
            "me/d",
            "--note",
            "{id: n, type: prompt_response, prompt: P, answer: A}",
        ],
    );
    e.ok_in(
        "a",
        &[
            "note",
            "add",
            "me/d",
            "--note",
            "{id: m, type: prompt_response, prompt: P, answer: A}",
        ],
    );
    sync(&e, "a");
    sync(&e, "b");

    for (p, v) in [("a", "A"), ("b", "B")] {
        e.ok_in(
            p,
            &[
                "note",
                "edit",
                "me/d:n",
                "--set",
                &format!("answer={v}1"),
                "--set",
                &format!("prompt=P{v}"),
            ],
        );
        e.ok_in(
            p,
            &["note", "edit", "me/d:m", "--set", &format!("answer=M{v}")],
        );
    }
    sync(&e, "a");
    let o = e.run_in("b", &["sync", "--media", "none"], None);
    assert!(o.status.success());
    assert!(
        stdout(&o).contains("2 open conflicts and 0 rejected changes: run `inza conflicts`"),
        "{}",
        stdout(&o)
    );
    assert_eq!(sync(&e, "b")["open_conflicts"], 2);

    // The first push wins on the server; b's values are the proposed ones.
    let list = e.ok_in("b", &["conflicts"]);
    assert_eq!(list["rejected"], Value::Array(vec![]));
    let cs = list["conflicts"].as_array().unwrap().clone();
    assert_eq!(cs.len(), 2);
    let by = |id: &str| cs.iter().find(|c| c["record_id"] == id).unwrap().clone();
    let (n, m) = (by("me/d:n"), by("me/d:m"));
    assert_eq!(
        (n["kind"].as_str(), n["open"].as_bool()),
        (Some("field"), Some(true))
    );
    let fields: BTreeSet<String> = strings(&n["fields"], "name").into_iter().collect();
    assert_eq!(fields, ["answer".to_string(), "prompt".to_string()].into());
    let answer = n["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "answer")
        .unwrap();
    assert_eq!(
        (
            answer["current"][0]["html"].as_str(),
            answer["proposed"][0]["html"].as_str()
        ),
        (Some("A1"), Some("B1"))
    );
    assert_eq!(
        note_field(&e, "b", "me/d:n", "answer"),
        "A1",
        "b shows the server's value"
    );

    let (nid, mid) = (n["id"].as_str().unwrap(), m["id"].as_str().unwrap());
    let common: String = nid
        .chars()
        .zip(mid.chars())
        .take_while(|(x, y)| x == y)
        .map(|p| p.0)
        .collect();
    if !common.is_empty() {
        let msg = e.err_in("b", &["conflicts", "resolve", &common], "usage");
        assert!(msg.contains("2 conflicts"), "{msg}");
    }
    e.err_in("b", &["conflicts", "resolve", "ffff"], "not_found");
    let msg = e.err_in("b", &["conflicts", "resolve", nid, "--value", "X"], "usage");
    assert!(msg.contains("--field"), "{msg}");
    let msg = e.err_in(
        "b",
        &["conflicts", "resolve", nid, "--field", "nope"],
        "usage",
    );
    assert!(msg.contains("answer") && msg.contains("prompt"), "{msg}");

    // The text list shows IDs that `resolve` takes.
    let t = stdout(&e.run_in("b", &["conflicts"], None));
    let shown: Vec<&str> = t
        .lines()
        .filter(|l| l.contains(" note me/d:"))
        .map(|l| l.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(shown.len(), 2, "{t}");
    let shown_n = shown.iter().find(|s| nid.starts_with(**s)).unwrap();

    // A new value for one field is checked like a note edit, and the other
    // field keeps the current value.
    e.err_in(
        "b",
        &[
            "conflicts",
            "resolve",
            shown_n,
            "--field",
            "answer",
            "--value",
            "<div class=\"x\">y</div>",
        ],
        "deck",
    );
    e.ok_in(
        "b",
        &[
            "conflicts",
            "resolve",
            shown_n,
            "--field",
            "answer",
            "--value",
            "Mine",
        ],
    );
    e.ok_in("b", &["conflicts", "resolve", mid, "--keep", "proposed"]);
    let msg = e.err_in("b", &["conflicts", "resolve", mid], "usage");
    assert!(msg.contains("resolved already"), "{msg}");
    assert_eq!(
        e.ok_in("b", &["conflicts"])["conflicts"],
        Value::Array(vec![])
    );
    sync(&e, "b");
    let v = sync(&e, "a");
    assert_eq!(v["open_conflicts"], 0);
    assert_eq!(note_field(&e, "a", "me/d:n", "answer"), "Mine");
    assert_eq!(note_field(&e, "a", "me/d:n", "prompt"), "PA");
    assert_eq!(note_field(&e, "a", "me/d:m", "answer"), "MB");
    let all = e.ok_in("a", &["conflicts", "list", "--all"])["conflicts"].clone();
    assert_eq!(strings(&all, "open").len(), 2);
    assert!(
        all.as_array().unwrap().iter().all(|c| c["open"] == false),
        "{all}"
    );
}

#[test]
#[ignore = "needs a server: INZA_TEST_SERVER (see the file comment)"]
fn an_edit_of_a_deleted_note_can_restore_it() {
    let e = Env::new();
    sign_in(&e, &["a", "b"], "deleted");
    e.ok_in("a", &["deck", "create", "me/d", "D"]);
    e.ok_in(
        "a",
        &[
            "note",
            "add",
            "me/d",
            "--note",
            "{id: n, type: prompt_response, prompt: P, answer: A}",
        ],
    );
    sync(&e, "a");
    sync(&e, "b");
    e.ok_in("a", &["note", "delete", "me/d:n"]);
    e.ok_in("b", &["note", "edit", "me/d:n", "--set", "answer=Edited"]);
    sync(&e, "a");
    assert_eq!(sync(&e, "b")["open_conflicts"], 1);
    let c = e.ok_in("b", &["conflicts"])["conflicts"][0].clone();
    assert_eq!(
        (c["kind"].as_str(), c["record_id"].as_str()),
        (Some("edit_on_deleted"), Some("me/d:n"))
    );
    let t = stdout(&e.run_in("b", &["conflicts"], None));
    assert!(t.contains("--restore"), "{t}");
    e.ok_in(
        "b",
        &[
            "conflicts",
            "resolve",
            c["id"].as_str().unwrap(),
            "--keep",
            "proposed",
            "--restore",
        ],
    );
    sync(&e, "b");
    sync(&e, "a");
    let n = e.ok_in("a", &["note", "show", "me/d:n"]);
    assert_eq!(
        (
            n["status"].as_str(),
            n["note"]["answer"][0]["html"].as_str()
        ),
        (Some("live"), Some("Edited"))
    );
}

#[test]
#[ignore = "needs a server: INZA_TEST_SERVER (see the file comment)"]
fn media_uploads_once_and_downloads_on_demand() {
    let e = Env::new();
    sign_in(&e, &["a", "b"], "media");
    let bytes = format!("audio {}", account("bytes"));
    e.write("src/assets/s.mp3", &bytes);
    e.write(
        "src/n.yaml",
        "id: n\ntype: prompt_response\nprompt:\n  - html: P\n    media: [{kind: audio, src: assets/s.mp3}]\nanswer: A\n",
    );
    e.ok_in("a", &["deck", "create", "me/d", "D"]);
    e.ok_in("a", &["note", "add", "me/d", "src/n.yaml"]);
    assert_eq!(e.ok_in("a", &["status"])["media"]["pending_upload"], 1);
    let v = sync(&e, "a");
    assert_eq!(v["media"]["uploaded"], 1);
    assert_eq!(e.ok_in("a", &["status"])["media"]["pending_upload"], 0);
    assert_eq!(sync(&e, "a")["media"]["uploaded"], 0, "uploaded once");

    // --media none: b knows the file, but does not have it.
    assert_eq!(sync(&e, "b")["media"]["downloaded"], 0);
    let m = &e.ok_in("b", &["status"])["media"];
    assert_eq!(
        (m["missing"].as_u64(), m["local"].as_u64()),
        (Some(1), Some(0))
    );
    // Export needs the media, and writes nothing without it.
    let msg = e.err_in("b", &["deck", "export", "me/d", "out"], "invalid");
    assert!(msg.contains("assets/s.mp3"), "{msg}");
    assert!(!e.dir().join("out").exists());

    // The new card is due soon, so due-soon downloads it.
    let v = e.ok_in("b", &["sync", "--media", "due-soon"]);
    assert_eq!(v["media"]["downloaded"], 1, "{v}");
    let m = &e.ok_in("b", &["status"])["media"];
    assert_eq!(
        (m["missing"].as_u64(), m["local"].as_u64()),
        (Some(0), Some(1))
    );
    assert_eq!(e.ok_in("b", &["sync"])["media"]["downloaded"], 0);
    e.ok_in("b", &["deck", "export", "me/d", "out"]);
    assert_eq!(
        std::fs::read_to_string(e.dir().join("out/assets/s.mp3")).unwrap(),
        bytes
    );
}

#[test]
#[ignore = "needs a server: INZA_TEST_SERVER (see the file comment)"]
fn a_mask_conflict_takes_a_json_value() {
    let e = Env::new();
    sign_in(&e, &["a", "b"], "mask");
    e.ok_in("a", &["deck", "new", "d", "--id", "me/d"]);
    e.ok_in("a", &["deck", "import", "d", "--yes"]);
    sync(&e, "a");
    sync(&e, "b");
    let key = "me/d:shape-names";
    let masks = e.ok_in("a", &["note", "show", key])["note"]["masks"].clone();
    for (p, answer) in [("a", "from a"), ("b", "from b")] {
        let mut m = masks.clone();
        m[0]["answer"] = Value::String(answer.into());
        e.ok_in(p, &["note", "edit", key, "--set", &format!("masks={m}")]);
    }
    sync(&e, "a");
    assert_eq!(sync(&e, "b")["open_conflicts"], 1);
    let c = e.ok_in("b", &["conflicts"])["conflicts"][0].clone();
    let f = &c["fields"][0];
    let name = f["name"].as_str().unwrap();
    assert!(name.starts_with("masks/"), "{c}");
    let mut chosen = f["proposed"].clone();
    // A value of neither side: the proposed mask with a new answer.
    let s = chosen.to_string().replace("from b", "mine");
    chosen = serde_json::from_str(&s).unwrap();
    e.ok_in(
        "b",
        &[
            "conflicts",
            "resolve",
            c["id"].as_str().unwrap(),
            "--field",
            name,
            "--value",
            &chosen.to_string(),
        ],
    );
    sync(&e, "b");
    sync(&e, "a");
    let m = &e.ok_in("a", &["note", "show", key])["note"]["masks"][0]["answer"];
    assert!(m.to_string().contains("mine"), "{m}");
}

/// Notes of about 300 KiB each, so a sync needs a round for every few.
fn big_notes(e: &Env, profile: &str, n: usize) {
    e.ok_in(profile, &["deck", "create", "me/big", "Big"]);
    for i in 0..n {
        let file = format!("n{i}.yaml");
        e.write(
            &file,
            &format!(
                "{{id: n{i}, type: prompt_response, prompt: P{i}, answer: \"{}\"}}",
                "x".repeat(300_000)
            ),
        );
        e.ok_in(profile, &["note", "add", "me/big", &file]);
    }
}

#[test]
#[ignore = "needs a server: INZA_TEST_SERVER (see the file comment)"]
fn sync_goes_through_a_bad_network() {
    let e = Env::new();
    let p = Proxy::start(&server());
    let acc = account("faults");
    sign_in_as(&e, &p.url, &["a"], &acc);
    sign_in_as(&e, &server(), &["b"], &acc);
    big_notes(&e, "a", 24);
    // More failures than the retries of one command, but each one after
    // a round that went through: the sync goes on to the end.
    let faults = [
        Fault::DropResponse,
        Fault::Reset,
        Fault::DropUpload,
        Fault::Status(500),
        Fault::Status(429),
        Fault::DropResponse,
        Fault::Status(503),
    ];
    let script: Vec<Fault> = faults.iter().flat_map(|f| [*f, Fault::Pass]).collect();
    p.script(&script);
    let v = sync(&e, "a");
    assert_eq!(v["rejected"], 0, "{v}");
    let failed = p.log().iter().filter(|f| **f != Fault::Pass).count();
    assert!(failed >= 6, "{:?}", p.log());
    p.clear();

    // Nothing was lost or stored twice.
    sync(&e, "b");
    let notes = e.ok_in("b", &["note", "list", "me/big"]);
    assert_eq!(notes.as_array().unwrap().len(), 24);
    assert_eq!(
        note_field(&e, "b", "me/big:n23", "answer")
            .as_str()
            .unwrap()
            .len(),
        300_000
    );
    assert_eq!(sync(&e, "a")["rounds"], 1);

    // Six failures in a row end the command; the changes stay queued.
    e.ok_in("a", &["note", "edit", "me/big:n0", "--set", "answer=later"]);
    p.script(&[Fault::Reset; 6]);
    e.err_in("a", &["sync"], "network");
    assert_eq!(e.ok_in("a", &["status"])["unsent_changes"], 1);
    // An older client (HTTP 426) keeps them too.
    p.script(&[Fault::Status(426)]);
    let m = e.err_in("a", &["sync"], "update_required");
    assert!(m.contains("stay queued"), "{m}");
    assert_eq!(e.ok_in("a", &["status"])["unsent_changes"], 1);
    sync(&e, "a");
    sync(&e, "b");
    assert_eq!(note_field(&e, "b", "me/big:n0", "answer"), "later");
}

#[test]
#[ignore = "needs a server: INZA_TEST_SERVER (see the file comment)"]
fn media_and_id_limits_of_the_server() {
    let e = Env::new();
    let p = Proxy::start(&server());
    sign_in_as(&e, &p.url, &["a"], &account("limits"));
    e.ok_in("a", &["deck", "create", "me/m", "M"]);
    e.write("assets/s.mp3", "ID3 sound");
    e.write(
        "n.yaml",
        "id: n\ntype: prompt_response\nprompt:\n  - html: P\n    media: [{kind: audio, src: assets/s.mp3}]\nanswer: A\n",
    );
    e.ok_in("a", &["note", "add", "me/m", "n.yaml"]);

    // The media routes take the account rate too (HTTP 429): retried as
    // the sync is.
    p.fault_path("/v1/media/");
    p.script(&[Fault::Status(429), Fault::Status(429)]);
    let v = e.ok_in("a", &["sync"]);
    assert_eq!(v["media"]["uploaded"], 1, "{v}");
    assert_eq!(
        p.log()[..3],
        [Fault::Status(429), Fault::Status(429), Fault::Pass]
    );
    // A server that stays down is a network error; the file stays queued.
    e.write("assets/t.mp3", "ID3 other");
    e.write(
        "o.yaml",
        "id: o\ntype: prompt_response\nprompt:\n  - html: P\n    media: [{kind: audio, src: assets/t.mp3}]\nanswer: A\n",
    );
    e.ok_in("a", &["note", "add", "me/m", "o.yaml"]);
    p.script(&[Fault::Status(503); 6]);
    let m = e.err_in("a", &["sync"], "network");
    assert!(m.contains("HTTP 503"), "{m}");
    assert_eq!(e.ok_in("a", &["status"])["media"]["pending_upload"], 1);
    p.clear();
    assert_eq!(e.ok_in("a", &["sync"])["media"]["uploaded"], 1);

    // An ID longer than 1 KiB: the server rejects the change, and
    // `inza conflicts` says why; later changes still sync.
    let long = "x".repeat(1100);
    e.ok_in(
        "a",
        &[
            "note",
            "add",
            "me/m",
            "--note",
            &format!("{{id: {long}, type: prompt_response, prompt: P, answer: A}}"),
        ],
    );
    e.ok_in("a", &["deck", "edit", "me/m", "--title", "M2"]);
    let v = sync(&e, "a");
    assert!(v["rejected"].as_u64() >= Some(1), "{v}");
    for r in e.ok_in("a", &["conflicts"])["rejected"].as_array().unwrap() {
        assert!(r["reason"].as_str().unwrap().contains("1024"), "{r}");
    }
    assert_eq!(e.ok_in("a", &["deck", "list"])[0]["title"], "M2");
}

#[test]
#[ignore = "needs a server: INZA_TEST_SERVER (see the file comment)"]
fn commands_on_one_profile_at_once() {
    let e = Env::new();
    sign_in(&e, &["a", "b"], "parallel");
    // Enough notes that a sync takes a while to apply.
    let mut t = String::from("notes:\n");
    for i in 0..300 {
        t.push_str(&format!(
            "  - {{id: m{i}, type: prompt_response, prompt: Q{i}, answer: A}}\n"
        ));
    }
    e.write("pkg/deck.yaml", "format: open-deck\nid: me/d\ntitle: D\n");
    e.write("pkg/notes/n.yaml", &t);
    e.ok_in("a", &["deck", "import", "pkg", "--yes"]);
    sync(&e, "a");
    sync(&e, "b");
    // Syncs, answers, and new notes at the same time on one profile: one
    // sync runs at a time, and each command waits for the others' writes.
    // 8 processes at once: the most the test machines allow.
    const ROUNDS: usize = 2;
    std::thread::scope(|s| {
        let mut runs = Vec::new();
        for i in 0..ROUNDS {
            let e = &e;
            runs.push(s.spawn(move || {
                let note = format!("{{id: n{i}, type: prompt_response, prompt: P{i}, answer: A}}");
                e.ok_in("a", &["note", "add", "me/d", "--note", &note]);
            }));
            runs.push(s.spawn(move || {
                e.ok_in("a", &["study", "--grade", "good"]);
            }));
            runs.push(s.spawn(move || {
                e.ok_in("a", &["sync", "--media", "none"]);
            }));
            runs.push(s.spawn(move || {
                e.ok_in("b", &["sync", "--media", "none"]);
            }));
        }
        for r in runs {
            r.join().unwrap();
        }
    });
    sync(&e, "a");
    sync(&e, "b");
    let cards = |p| {
        let mut v: Vec<(String, Value)> = e
            .ok_in(p, &["card", "list"])
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["card_id"].as_str().unwrap().to_string(),
                    c["reps"].clone(),
                )
            })
            .collect();
        v.sort_by(|x, y| x.0.cmp(&y.0));
        v
    };
    assert_eq!(cards("a").len(), 300 + ROUNDS);
    assert_eq!(cards("a"), cards("b"));
    // Every answer is kept on both, also when two picked the same card.
    for p in ["a", "b"] {
        assert_eq!(e.ok_in(p, &["stats"])["reviews_today"], ROUNDS, "{p}");
    }
}
