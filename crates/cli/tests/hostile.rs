//! Hostile and broken input: packages that try to read outside
//! themselves or block the reader, broken profiles, and a store that
//! another process holds. Every case ends with an error that says what to
//! do, never a hang, a panic, or a silent change.

mod common;

use common::{Env, json};

/// A valid one-note package in `dir`.
fn package(e: &Env, dir: &str) {
    e.write(
        &format!("{dir}/deck.yaml"),
        "format: open-deck\nid: me/h\ntitle: H\n",
    );
    e.write(
        &format!("{dir}/notes/n.yaml"),
        "notes:\n  - {id: a, type: prompt_response, prompt: P, answer: A}\n",
    );
}

/// `deck check` fails with one `package.unreadable` problem about `file`,
/// and `deck import` imports nothing.
fn refused(e: &Env, dir: &str, file: &str) {
    let o = e.run(&["deck", "check", dir, "--json"]);
    assert_eq!(o.status.code(), Some(1));
    let v = json(&o);
    assert_eq!(v["problems"][0]["code"], "package.unreadable", "{v}");
    assert_eq!(v["problems"][0]["file"], file, "{v}");
    e.err(&["deck", "import", dir, "--yes"], "deck");
    assert_eq!(e.ok(&["deck", "list"]), serde_json::json!([]));
}

#[cfg(unix)]
#[test]
fn a_package_cannot_link_to_files_outside_it() {
    let e = Env::new();
    e.write("secret.txt", "id_ed25519");
    package(&e, "pkg");
    std::os::unix::fs::symlink(e.dir().join("secret.txt"), e.dir().join("pkg/notes/x.yaml"))
        .unwrap();
    refused(&e, "pkg", "notes/x.yaml");

    // A link inside the package is fine.
    let e = Env::new();
    package(&e, "pkg");
    std::fs::create_dir_all(e.dir().join("pkg/assets")).unwrap();
    std::os::unix::fs::symlink(
        e.dir().join("pkg/notes/n.yaml"),
        e.dir().join("pkg/assets/copy.txt"),
    )
    .unwrap();
    assert_eq!(e.ok(&["deck", "check", "pkg"])["valid"], true);
}

#[cfg(unix)]
#[test]
fn pipes_and_devices_never_block_a_package_read() {
    let mkfifo = |p: &std::path::Path| {
        let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    };
    let e = Env::new();
    package(&e, "pkg");
    mkfifo(&e.dir().join("pkg/notes/pipe.yaml"));
    refused(&e, "pkg", "notes/pipe.yaml");

    // The package path itself.
    let e = Env::new();
    mkfifo(&e.dir().join("deck.zip"));
    e.err(&["deck", "import", "deck.zip", "--yes"], "deck");
    let o = e.run(&["deck", "check", "/dev/zero", "--json"]);
    assert_eq!(o.status.code(), Some(1));

    // A note's media file.
    let e = Env::new();
    e.ok(&["deck", "create", "me/h", "H"]);
    std::fs::create_dir_all(e.dir().join("assets")).unwrap();
    mkfifo(&e.dir().join("assets/a.mp3"));
    e.err(
        &[
            "note",
            "add",
            "me/h",
            "--note",
            "{id: a, type: prompt_response, prompt: P, answer: A, media: [{kind: audio, src: assets/a.mp3}]}",
        ],
        "usage",
    );
}

#[test]
fn values_may_start_with_a_hyphen_after_an_equals_sign() {
    let e = Env::new();
    e.ok(&["deck", "create", "me/h", "H"]);
    assert_eq!(
        e.ok(&["deck", "edit", "me/h", "--title=-5 days"])["title"],
        "-5 days"
    );
    e.ok(&[
        "note",
        "add",
        "me/h",
        "--note={id: a, type: prompt_response, prompt: P, answer: '-1'}",
    ]);
    e.ok(&["note", "edit", "me/h:a", "--set=answer=-2"]);
    let v = e.ok(&["note", "show", "me/h:a"]);
    assert_eq!(v["note"]["answer"][0]["html"], "-2");
    assert_eq!(
        e.ok(&["card", "list", "--text=-2"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Without `=`, an option never takes the next flag as its text: an
    // unquoted empty variable must not set the title to `--json`.
    let o = e.run(&["deck", "edit", "me/h", "--title", "--json"]);
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(e.ok(&["deck", "list"])[0]["title"], "-5 days");
}
