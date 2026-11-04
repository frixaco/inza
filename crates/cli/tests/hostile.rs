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
fn a_note_cannot_link_to_media_outside_its_folder() {
    // As in a package: a downloaded note file and its assets folder must
    // not copy a file such as a private key into the account.
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("id_ed25519"), "secret").unwrap();
    let e = Env::new();
    e.ok(&["deck", "create", "me/h", "H"]);
    std::fs::create_dir_all(e.dir().join("dl/assets")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("id_ed25519"),
        e.dir().join("dl/assets/a.mp3"),
    )
    .unwrap();
    e.write(
        "dl/n.yaml",
        "{id: a, type: prompt_response, prompt: P, answer: A, media: [{kind: audio, src: assets/a.mp3}]}",
    );
    let m = e.err(&["note", "add", "me/h", "dl/n.yaml"], "usage");
    assert!(m.contains("outside"), "{m}");
    let m = e.err(
        &["note", "add", "me/h", "dl/n.yaml", "--assets-dir", "dl"],
        "usage",
    );
    assert!(m.contains("outside"), "{m}");
    assert_eq!(e.ok(&["note", "list", "me/h"]), serde_json::json!([]));

    // A link that stays inside the folder is fine.
    e.write("dl/assets/real.mp3", "ID3");
    std::fs::remove_file(e.dir().join("dl/assets/a.mp3")).unwrap();
    std::os::unix::fs::symlink("real.mp3", e.dir().join("dl/assets/a.mp3")).unwrap();
    e.ok(&["note", "add", "me/h", "dl/n.yaml"]);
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

#[cfg(unix)]
#[test]
fn a_package_cannot_write_to_the_terminal_through_problems() {
    // Escape sequences in a file name and in note content that the
    // problems quote. OSC 52 sets the clipboard.
    let esc = "\u{1b}]52;c;cHduZWQ=\u{7}\u{1b}[2J\r";
    let e = Env::new();
    package(&e, "pkg");
    e.write(
        &format!("pkg/notes/x{esc}.yaml"),
        "notes:\n  - {id: b, type: bad}\n",
    );
    e.write(
        "pkg/notes/y.yaml",
        "notes:\n  - {id: \"c\\e[31m\", type: prompt_response, prompt: \"<x\\e[2J>\", answer: A}\n",
    );
    let bad = |b: &[u8]| b.iter().any(|b| matches!(b, 0x1b | 0x07 | b'\r'));
    let o = e.run(&["deck", "check", "pkg"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(!bad(&o.stdout), "{:?}", common::stdout(&o));
    assert!(common::stdout(&o).contains("note.type_unknown"));
    let o = e.run(&["deck", "import", "pkg", "--yes"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(!bad(&o.stderr), "{:?}", String::from_utf8_lossy(&o.stderr));
    // JSON keeps the text as it is, escaped by JSON.
    let o = e.run(&["deck", "check", "pkg", "--json"]);
    let v = json(&o);
    let files: Vec<&str> = v["problems"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["file"].as_str())
        .collect();
    assert!(
        files.contains(&format!("notes/x{esc}.yaml").as_str()),
        "{v}"
    );
}

/// Runs `inza ARGS --json` with a link at `link_name` + the process ID,
/// in the working directory, to `target`, made just before `inza` starts:
/// a file name that another user could guess.
#[cfg(unix)]
fn with_link_at_pid(
    e: &Env,
    args: &[&str],
    link_name: &str,
    target: &std::path::Path,
) -> std::process::Output {
    use std::os::unix::process::CommandExt;
    // Built before the fork: the child may not allocate.
    let mut link = [0u8; 4096];
    let prefix = e.dir().join(link_name);
    let prefix = prefix.as_os_str().as_encoded_bytes();
    link[..prefix.len()].copy_from_slice(prefix);
    let mut to = std::ffi::CString::new(target.as_os_str().as_encoded_bytes())
        .unwrap()
        .into_bytes_with_nul();
    to.shrink_to_fit();
    let n = prefix.len();
    let mut c = e.command("profile", args);
    c.arg("--json");
    unsafe {
        c.pre_exec(move || {
            let mut path = link;
            let mut digits = [0u8; 20];
            let mut pid = libc::getpid() as u32;
            let mut k = 0;
            loop {
                digits[k] = b'0' + (pid % 10) as u8;
                k += 1;
                pid /= 10;
                if pid == 0 {
                    break;
                }
            }
            for i in 0..k {
                path[n + i] = digits[k - 1 - i];
            }
            path[n + k] = 0;
            libc::symlink(to.as_ptr().cast(), path.as_ptr().cast());
            Ok(())
        });
    }
    c.output().unwrap()
}

#[cfg(unix)]
#[test]
fn an_export_never_writes_through_a_planted_link() {
    let e = Env::new();
    package(&e, "pkg");
    e.ok(&["deck", "import", "pkg", "--yes"]);
    e.write("victim.txt", "keep me");
    let victim = e.dir().join("victim.txt");
    let o = with_link_at_pid(
        &e,
        &["deck", "export", "me/h", "out.zip"],
        ".out.zip.inza-export-",
        &victim,
    );
    assert!(o.status.success(), "{}", common::stdout(&o));
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
    assert!(
        std::fs::symlink_metadata(e.dir().join("out.zip"))
            .unwrap()
            .is_file()
    );

    // A folder export, with a link to a folder.
    std::fs::create_dir(e.dir().join("victim")).unwrap();
    let o = with_link_at_pid(
        &e,
        &["deck", "export", "me/h", "out"],
        ".out.inza-export-",
        &e.dir().join("victim"),
    );
    assert!(o.status.success(), "{}", common::stdout(&o));
    assert_eq!(
        std::fs::read_dir(e.dir().join("victim")).unwrap().count(),
        0
    );
    assert!(
        std::fs::symlink_metadata(e.dir().join("out"))
            .unwrap()
            .is_dir()
    );
    assert_eq!(
        json(&e.run(&["deck", "check", "out", "--json"]))["notes"],
        1
    );
}

#[test]
fn a_wide_table_prints_its_cells_not_its_grid() {
    // 20 rows of 1000 cells of 1000 columns each: a grid of 20 million
    // places in a note of about 500 KB.
    let cells = "<td colspan=\"1000\">x</td>".repeat(1000);
    let table = format!("<table>{}</table>", format!("<tr>{cells}</tr>").repeat(20));
    let e = Env::new();
    e.ok(&["deck", "create", "me/h", "H"]);
    e.write(
        "n.json",
        &serde_json::json!({"id": "t", "type": "prompt_response", "prompt": table, "answer": "A"})
            .to_string(),
    );
    e.ok(&["note", "add", "me/h", "n.json"]);
    let o = e.run(&["card", "show", "me/h:t:"]);
    assert!(o.status.success());
    // Each cell once, with its separator: about 4 bytes per cell.
    assert!(o.stdout.len() < 200_000, "{} bytes", o.stdout.len());
    assert_eq!(o.stdout.iter().filter(|b| **b == b'x').count(), 20_000);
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

/// Runs `inza ARGS --json` with files limited to `limit` bytes: a write
/// past it fails as on a full disk.
#[cfg(unix)]
fn with_file_limit(e: &Env, args: &[&str], limit: u64) -> std::process::Output {
    use std::os::unix::process::CommandExt;
    let mut c = e.command("profile", args);
    c.arg("--json");
    unsafe {
        c.pre_exec(move || {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let r = libc::rlimit {
                rlim_cur: limit as libc::rlim_t,
                rlim_max: limit as libc::rlim_t,
            };
            if libc::setrlimit(libc::RLIMIT_FSIZE, &r) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    c.output().unwrap()
}

#[cfg(unix)]
#[test]
fn a_failed_export_leaves_no_part_of_a_package() {
    let e = Env::new();
    // About 80 KiB of text that does not compress much.
    let mut x: u64 = 1;
    let mut notes = String::from("notes:\n");
    for i in 0..1000 {
        let answer: String = (0..80)
            .map(|_| {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                char::from(b'a' + (x >> 59) as u8 % 26)
            })
            .collect();
        notes.push_str(&format!(
            "  - {{id: n{i}, type: prompt_response, prompt: P{i}, answer: {answer}}}\n"
        ));
    }
    e.write("pkg/deck.yaml", "format: open-deck\nid: me/h\ntitle: H\n");
    e.write("pkg/notes/n.yaml", &notes);
    e.ok(&["deck", "import", "pkg", "--yes"]);
    let entries = || {
        let mut v: Vec<String> = std::fs::read_dir(e.dir())
            .unwrap()
            .map(|d| d.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    let before = entries();

    // A new ZIP and a new folder: nothing at the path, nothing left beside.
    for out in ["out.zip", "out"] {
        let o = with_file_limit(&e, &["deck", "export", "me/h", out], 40_000);
        common::error_of(&o, &["deck", "export", out], "io");
        assert_eq!(entries(), before, "{out}");
    }
    // An empty folder stays.
    std::fs::create_dir(e.dir().join("empty")).unwrap();
    let o = with_file_limit(&e, &["deck", "export", "me/h", "empty"], 40_000);
    common::error_of(&o, &["deck", "export", "empty"], "io");
    assert_eq!(std::fs::read_dir(e.dir().join("empty")).unwrap().count(), 0);

    // --force keeps the old ZIP when the new one cannot be written.
    e.ok(&["deck", "export", "me/h", "old.zip"]);
    let old = std::fs::read(e.dir().join("old.zip")).unwrap();
    let o = with_file_limit(
        &e,
        &["deck", "export", "me/h", "old.zip", "--force"],
        40_000,
    );
    common::error_of(&o, &["deck", "export", "old.zip"], "io");
    assert_eq!(std::fs::read(e.dir().join("old.zip")).unwrap(), old);

    // With space, the same exports work, and the folder imports whole.
    e.ok(&["deck", "export", "me/h", "out.zip"]);
    e.ok(&["deck", "export", "me/h", "empty"]);
    let check = e.run(&["deck", "check", "empty", "--json"]);
    assert_eq!(json(&check)["notes"], 1000);
}

#[test]
fn a_note_file_or_stdin_larger_than_a_package_file_is_refused() {
    // The read stops at the limit: `/dev/zero` or an endless pipe would
    // fill the memory. A sparse file stands in for them.
    let e = Env::new();
    e.ok(&["deck", "create", "me/h", "H"]);
    let big = e.dir().join("big.yaml");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(101 << 20)
        .unwrap();
    let m = e.err(&["note", "add", "me/h", "big.yaml"], "usage");
    assert!(m.contains("larger than 100 MiB"), "{m}");
    let o = e
        .command("profile", &["note", "add", "me/h", "-", "--json"])
        .stdin(std::fs::File::open(&big).unwrap())
        .output()
        .unwrap();
    let m = common::error_of(&o, &["note", "add", "-"], "usage");
    assert!(m.contains("<stdin> is larger than 100 MiB"), "{m}");
    // A media file of the note too.
    std::fs::create_dir(e.dir().join("assets")).unwrap();
    std::fs::File::create(e.dir().join("assets/big.png"))
        .unwrap()
        .set_len(101 << 20)
        .unwrap();
    let note = "{id: a, type: prompt_response, prompt: P, answer: A, media: [{kind: image, src: assets/big.png, alt: X}]}";
    let m = e.err(&["note", "add", "me/h", "--note", note], "usage");
    assert!(m.contains("larger than 100 MiB"), "{m}");
    assert_eq!(e.ok(&["note", "list", "me/h"]), serde_json::json!([]));
}

#[test]
fn a_damaged_store_says_what_to_do() {
    let e = Env::new();
    package(&e, "pkg");
    e.ok(&["deck", "import", "pkg", "--yes"]);
    // Two pages in the middle of the file, overwritten.
    let path = e.profile_dir("profile").join("inza.sqlite");
    let mut b = std::fs::read(&path).unwrap();
    assert!(b.len() > 6 * 4096, "{}", b.len());
    b[3 * 4096..5 * 4096].fill(0x5a);
    std::fs::write(&path, b).unwrap();
    let m = e.err(&["card", "list"], "storage");
    assert!(m.contains("damaged") && m.contains("inza sync"), "{m}");
}
