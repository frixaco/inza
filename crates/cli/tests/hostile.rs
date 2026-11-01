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
    assert_eq!(json(&o)["problems"][0]["code"], "package.unreadable");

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

#[test]
fn a_command_waits_for_another_commands_write() {
    let e = Env::new();
    e.ok(&["deck", "create", "me/h", "H"]);
    let db = rusqlite::Connection::open(e.profile_dir("profile").join("inza.sqlite")).unwrap();
    db.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let started = std::time::Instant::now();
    std::thread::scope(|s| {
        let add = s.spawn(|| {
            e.ok(&[
                "note",
                "add",
                "me/h",
                "--note",
                "{id: a, type: prompt_response, prompt: P, answer: A}",
            ])
        });
        // Longer than SQLite's default wait of 5 s.
        std::thread::sleep(std::time::Duration::from_secs(6));
        db.execute_batch("ROLLBACK").unwrap();
        assert_eq!(add.join().unwrap()["key"], "me/h:a");
    });
    assert!(started.elapsed().as_secs() >= 6);
}

#[test]
fn first_commands_on_a_new_profile_at_once() {
    // Each one turns the new store to WAL. Two that try at once take the
    // same lock in turn, so SQLite fails one at once rather than wait. Three
    // rounds of 8, since the race is not certain in one.
    for _ in 0..3 {
        let e = Env::new();
        let runs: Vec<_> = (0..8)
            .map(|i| {
                e.command(
                    "profile",
                    &["deck", "create", &format!("me/d{i}"), "D", "--json"],
                )
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
            })
            .collect();
        for r in runs {
            let o = r.wait_with_output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        }
        assert_eq!(e.ok(&["deck", "list"]).as_array().unwrap().len(), 8);
    }
}

#[test]
fn parallel_answers_of_one_card_are_all_kept() {
    let e = Env::new();
    package(&e, "pkg");
    e.ok(&["deck", "import", "pkg", "--yes"]);
    let runs: Vec<_> = (0..8)
        .map(|_| {
            e.command(
                "profile",
                &["study", "--card", "me/h:a:", "--grade", "good", "--json"],
            )
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
        })
        .collect();
    for r in runs {
        let o = r.wait_with_output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    }
    assert_eq!(e.ok(&["card", "list"])[0]["reps"], 8);
    assert_eq!(
        e.ok(&["card", "history", "me/h:a:"])
            .as_array()
            .unwrap()
            .len(),
        8
    );
}

#[cfg(unix)]
#[test]
fn a_read_only_profile_says_so() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    e.ok(&["deck", "create", "me/h", "H"]);
    let dir = e.profile_dir("profile");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let probe = dir.join("probe");
    if std::fs::write(&probe, "").is_ok() {
        // Root ignores permissions.
        std::fs::remove_file(probe).unwrap();
    } else {
        let m = e.err(&["deck", "create", "me/i", "I"], "storage");
        assert!(m.contains("read-only"), "{m}");
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_broken_config_says_how_to_fix_it() {
    let e = Env::new();
    e.write("profile/config.json", "{\"server\": 5}");
    let m = e.err(&["deck", "list"], "io");
    assert!(m.contains("inza login"), "{m}");
    // A hand-edited server that is not a URL fails only where it is used.
    e.write(
        "profile/config.json",
        r#"{"server": "ftp://x", "account": "a", "token": {"access_token": "t"}}"#,
    );
    e.ok(&["deck", "list"]);
    let m = e.err(&["sync"], "usage");
    assert!(m.contains("config.json"), "{m}");
}

#[cfg(unix)]
#[test]
fn a_closed_pipe_ends_the_output_quietly() {
    use std::os::fd::{FromRawFd, OwnedFd};
    // `inza card list | head -1`, where head is gone before inza writes.
    let e = Env::new();
    package(&e, "pkg");
    e.ok(&["deck", "import", "pkg", "--yes"]);
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    drop(read);
    for args in [&["card", "list"][..], &["card", "list", "--json"]] {
        let o = e
            .command("profile", args)
            .stdout(write.try_clone().unwrap())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!((o.status.code(), err.as_ref()), (Some(0), ""), "{args:?}");
    }
}
