//! Faults against a real server (see server.rs): the network drops in the
//! middle of a sync and of media transfers, the server answers 5xx, 426,
//! and 429, and the app quits in the middle of a sync or an import. After
//! each one, nothing a device committed is lost and both devices agree.

use std::process::{Child, Command};
use std::time::{Duration, Instant};

use inza_core::Store;

use super::live::import;
use super::server::{Device, Mode, Server, user};
use super::{Pkg, TempDir, plain_deck};
use crate::account::Account;
use crate::sync::{Event, SyncErrorKind};

/// Local changes the server has not confirmed.
fn unacked(s: &Store) -> usize {
    s.device().unacked().unwrap()
}

fn integrity_ok(s: &Store) -> bool {
    let r: String = s
        .device()
        .connection()
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    r == "ok"
}

/// A deck large enough for several sync batches (1 MiB each).
fn big_deck(n: usize) -> Pkg {
    let mut p = plain_deck("faults/big", "Big", "big", 0);
    let mut notes = String::from("notes:\n");
    for i in 0..n {
        notes.push_str(&format!(
            "  - {{id: big-{i:05}, type: prompt_response, prompt: \"Question {i:05} with some text to make the event larger than a few bytes\", answer: \"Answer {i:05}, also with some more words\"}}\n"
        ));
    }
    p.notes = notes;
    p
}

/// The proxy cuts the device's connections in the middle of the requests
/// and responses of a large first push: each cut sync fails as Offline,
/// the next one resumes, and a second device gets every card.
#[test]
fn a_sync_cut_in_the_middle_loses_nothing() {
    let Some(srv) = Server::start(&[]) else {
        return;
    };
    let u = user("cut");
    let mut a = Device::new(&srv.proxy.url, &srv.token(&u));
    assert!(a.synced(15.0));
    // Three cuts, each after 150 KB on one connection, in either
    // direction (the batches are 1 MiB).
    srv.proxy.cut_after(150_000, 3);
    // The live socket goes too: else the push takes it, an open
    // connection the cuts do not reach.
    srv.proxy.cut();
    import(&a, &big_deck(3000));
    let cards = a.cards();
    assert_eq!(cards, 3000);
    let t0 = Instant::now();
    // A few seconds alone on a release server; more beside other tests.
    assert!(
        a.wait(300.0, |s| unacked(s) == 0),
        "unacked: {} ({:?})",
        unacked(&a.store()),
        a.log
    );
    eprintln!("3000 notes pushed through 3 cuts in {:?}", t0.elapsed());
    assert_eq!(srv.proxy.cuts_left(), 0, "every cut happened");
    assert!(
        a.log
            .iter()
            .any(|e| matches!(e, Event::Finished(Err(e)) if e.kind == SyncErrorKind::Offline))
    );
    let mut b = Device::new(&srv.proxy.url, &srv.token(&u));
    assert!(
        b.wait(180.0, |s| s.search(&Default::default()).unwrap().rows.len()
            == cards)
    );
    assert!(integrity_ok(&a.store()) && integrity_ok(&b.store()));
}

/// A deck with two audio files of 1.5 MB. The proxy in front of the object
/// store cuts uploads and downloads in the middle: the media sync fails,
/// the next sync uploads again, and the second device gets the exact bytes.
#[test]
fn media_cut_in_the_middle_of_upload_and_download() {
    let Some(srv) = Server::start(&[]) else {
        return;
    };
    let u = user("media");
    let mut a = Device::new(&srv.proxy.url, &srv.token(&u));
    assert!(a.synced(15.0));
    let tmp = TempDir::new();
    let mut pkg = plain_deck("faults/media", "Media", "m", 0);
    pkg.notes = "notes:\n  \
        - id: m1\n    type: prompt_response\n    prompt:\n      - html: one\n        media: [{kind: audio, src: assets/audio/one.mp3}]\n    answer: x\n  \
        - id: m2\n    type: prompt_response\n    prompt:\n      - html: two\n        media: [{kind: audio, src: assets/audio/two.mp3}]\n    answer: y\n"
        .into();
    let root = pkg.write(&tmp.0);
    std::fs::create_dir_all(root.join("assets/audio")).unwrap();
    let mut blobs = Vec::new();
    for name in ["one", "two"] {
        let mut b = vec![0u8; 1_500_000];
        getrandom::fill(&mut b).unwrap();
        std::fs::write(root.join(format!("assets/audio/{name}.mp3")), &b).unwrap();
        blobs.push(b);
    }
    // Two cuts in the middle of the uploads.
    srv.s3_proxy.cut_after(400_000, 2);
    let prepared = inza_core::import::prepare_path(&root).unwrap();
    a.store()
        .apply_import(&prepared, &Default::default())
        .unwrap();
    a.sync.now();
    let shas: Vec<String> = blobs
        .iter()
        .map(|b| inza_core::sync::types::hex(&inza_core::sync::types::sha256(b)))
        .collect();
    // Both cuts hit the uploads; later syncs upload again (backoff).
    let t0 = Instant::now();
    assert!(
        a.wait(30.0, |_| srv.s3_proxy.cuts_left() == 0),
        "{:?}",
        a.log
    );
    assert!(a.successes(1, 60.0), "{:?}", a.log);
    let n = a
        .log
        .iter()
        .filter(|e| matches!(e, Event::Finished(Ok(()))))
        .count();
    assert!(a.successes(n + 1, 60.0), "{:?}", a.log);
    // Two cuts in the middle of the downloads on a second device, which
    // asks for the blobs as a shown card would, until they arrive.
    srv.s3_proxy.cut_after(400_000, 2);
    let mut b = Device::new(&srv.proxy.url, &srv.token(&u));
    assert!(b.wait(30.0, |s| s.decks().unwrap().len() == 1));
    let have = |s: &mut Store| shas.iter().all(|h| s.has_media(h).unwrap_or(false));
    for _ in 0..30 {
        if b.wait(2.0, have) {
            break;
        }
        b.sync.fetch(shas.clone());
    }
    let s = b.store();
    for (h, bytes) in shas.iter().zip(&blobs) {
        assert_eq!(s.get_media(h).unwrap().as_deref(), Some(bytes.as_slice()));
    }
    assert_eq!(srv.s3_proxy.cuts_left(), 0, "the downloads were cut");
    eprintln!("media through 4 cuts in {:?}", t0.elapsed());
}

/// 5xx tries again with backoff, 426 asks to update Inza and waits for the
/// learner (SYNC §9.6), and a real rate limit (429) waits at least the
/// server's `Retry-After` (§9.7).
#[test]
fn server_errors_upgrade_required_and_rate_limit() {
    let Some(srv) = Server::start(&[("RATE_PER_SECOND", "0.3"), ("RATE_BURST", "3")]) else {
        return;
    };
    let u = user("status");
    let mut a = Device::new(&srv.proxy.url, &srv.token(&u));
    assert!(a.synced(15.0));

    srv.proxy.set(Mode::Respond(503));
    srv.proxy.cut();
    a.sync.now();
    for _ in 0..2 {
        assert!(
            a.wait_event(5.0, |e| matches!(
                e,
                Event::Finished(Err(e)) if e.kind == SyncErrorKind::Failed && e.message.contains("503")
            )),
            "{:?}",
            a.log
        );
    }

    // NeedsAction waits for the learner (sync.rs tests the timer).
    srv.proxy.set(Mode::Respond(426));
    a.sync.now();
    assert!(a.wait_event(5.0, |e| matches!(
        e,
        Event::Finished(Err(e)) if e.kind == SyncErrorKind::NeedsAction && e.message.contains("Update Inza")
    )));

    // The real server's rate limit: requests at once until it refuses.
    srv.proxy.set(Mode::Pass);
    let mut last_429: Option<(Instant, Duration)> = None;
    for _ in 0..10 {
        a.drain();
        let from = a.log.len();
        a.sync.now();
        assert!(a.wait_event(10.0, |e| matches!(e, Event::Finished(_))));
        let busy = a.log[from..].iter().find_map(|e| match e {
            Event::Finished(Err(e)) if e.retry_after.is_some() => e.retry_after,
            _ => None,
        });
        if let Some(wait) = busy {
            last_429 = Some((Instant::now(), wait));
            break;
        }
    }
    let (at, wait) = last_429.expect("a 429 from the server");
    assert!(a.wait_event(15.0, |e| matches!(e, Event::Started)));
    assert!(
        at.elapsed() + Duration::from_millis(100) >= wait,
        "tried again after {:?}, Retry-After {wait:?}",
        at.elapsed()
    );
}

// ---- the app quits ----

/// The test binary runs one of these in a child process, so the parent can
/// kill it like a crash or a force quit.
#[test]
#[ignore = "run by the parent tests"]
fn child() {
    let Ok(mode) = std::env::var("INZA_CHILD") else {
        return;
    };
    let dir = std::path::PathBuf::from(std::env::var("INZA_CHILD_DIR").unwrap());
    match mode.as_str() {
        "sync" => {
            let acct = Account::open(dir).unwrap();
            let (_sync, _events) =
                crate::sync::start(std::sync::Arc::new(std::sync::Mutex::new(acct)));
            std::thread::sleep(Duration::from_secs(600));
        }
        "import" => {
            let pkg = std::env::var("INZA_CHILD_PKG").unwrap();
            let acct = Account::open(dir.clone()).unwrap();
            let prepared = inza_core::import::prepare_path(pkg).unwrap();
            let mut s = acct.open_store().unwrap();
            // The parent kills from this point on.
            std::fs::write(dir.join(APPLYING), b"").unwrap();
            s.apply_import(&prepared, &Default::default()).unwrap();
        }
        "export" => {
            // Writes past this size fail, as on a full disk.
            #[cfg(unix)]
            unsafe {
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                let limit = libc::rlimit {
                    rlim_cur: EXPORT_LIMIT,
                    rlim_max: EXPORT_LIMIT,
                };
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
            }
            let out = std::path::PathBuf::from(std::env::var("INZA_CHILD_PKG").unwrap());
            let store = Account::open(dir).unwrap().open_store().unwrap();
            let r = crate::screens::deck::export_to(
                &std::sync::Mutex::new(store),
                "faults/export",
                &Default::default(),
                &out,
            );
            assert!(r.is_err(), "the export fit under the limit");
        }
        _ => panic!("unknown child mode {mode}"),
    }
}

/// A child process, killed when the test ends (also on a panic).
struct Kid(Child);

impl Kid {
    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Kid {
    fn drop(&mut self) {
        self.kill();
    }
}

fn spawn_child(mode: &str, dir: &std::path::Path, pkg: Option<&std::path::Path>) -> Kid {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args([
        "tests::faults::child",
        "--exact",
        "--include-ignored",
        "--nocapture",
    ])
    .env("INZA_CHILD", mode)
    .env("INZA_CHILD_DIR", dir)
    .stdout(std::process::Stdio::null());
    if let Some(p) = pkg {
        c.env("INZA_CHILD_PKG", p);
    }
    Kid(c.spawn().unwrap())
}

/// The app is killed again and again in the middle of a large push (the
/// proxy slows it down). After each kill the database is intact and keeps
/// its outbox; the next start resumes, and a second device gets it all.
/// The server finishes a request whose client died, holding the account
/// lock meanwhile, so the next start can wait behind it.
#[test]
fn the_app_quits_in_the_middle_of_a_sync() {
    let Some(srv) = Server::start(&[]) else {
        return;
    };
    let u = user("quit");
    let a = Device::new(&srv.proxy.url, &srv.token(&u));
    let dir = a.dir.0.clone();
    // The app was running and imported; now it quits for good.
    let prepared_dir = TempDir::new();
    let path = big_deck(8000).write(&prepared_dir.0);
    let prepared = inza_core::import::prepare_path(path).unwrap();
    a.store()
        .apply_import(&prepared, &Default::default())
        .unwrap();
    // Its sync worker stops; the children are the app from now on.
    let Device {
        dir: keep,
        sync,
        events,
        ..
    } = a;
    drop((sync, events));
    srv.proxy.delay(5);
    let open = || Account::open(dir.clone()).unwrap().open_store().unwrap();
    let mut before = unacked(&open());
    assert!(before > 0);
    // About 9 batches of 1 MiB. Each start resumes: it gets a batch
    // acked, and the kill comes right after, in the middle of the next
    // batch.
    for kill in 0..3 {
        let mut c = spawn_child("sync", &dir, None);
        let s = open();
        let end = Instant::now() + Duration::from_secs(120);
        while unacked(&s) == before {
            assert!(Instant::now() < end, "no batch acked after kill {kill}");
            std::thread::sleep(Duration::from_millis(5));
        }
        c.kill();
        let s = open();
        assert!(integrity_ok(&s), "after kill {kill}");
        let now = unacked(&s);
        eprintln!("kill {kill}: {now} unacked of {before}");
        assert!(now <= before, "the outbox grew: {before} → {now}");
        assert!(
            now > 0,
            "the push ended before kill {kill}: too few batches"
        );
        before = now;
    }
    srv.proxy.delay(0);
    let mut c = spawn_child("sync", &dir, None);
    let end = Instant::now() + Duration::from_secs(240);
    let s = open();
    while unacked(&s) > 0 {
        assert!(Instant::now() < end, "the last start did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    c.kill();
    let mut b = Device::new(&srv.proxy.url, &srv.token(&u));
    assert!(
        b.wait(120.0, |s| s.search(&Default::default()).unwrap().rows.len()
            == 8000)
    );
    drop(keep);
}

/// The file an import child writes just before it applies.
const APPLYING: &str = "applying";

/// Starts an import child on a new account and waits until it applies.
fn import_child(pkg: &std::path::Path) -> (TempDir, Kid, Instant) {
    let dir = TempDir::new();
    Account::open(dir.0.clone()).unwrap().open_store().unwrap();
    let c = spawn_child("import", &dir.0, Some(pkg));
    let end = Instant::now() + Duration::from_secs(60);
    while !dir.0.join(APPLYING).exists() {
        assert!(Instant::now() < end, "the import child did not start");
        std::thread::sleep(Duration::from_millis(1));
    }
    (dir, c, Instant::now())
}

/// The app is killed while it applies an import: the deck is either not
/// there or complete, never half imported (DECK §11), and the next import
/// works.
#[test]
fn the_app_quits_in_the_middle_of_an_import() {
    // No server needed; it runs with the fault tests so the window tests
    // stay quick.
    if super::server::stack().is_none() {
        return;
    }
    const N: usize = 5000;
    let tmp = TempDir::new();
    let path = big_deck(N).write(&tmp.0);
    let counts = |s: &mut Store| {
        (
            s.decks().unwrap().len(),
            s.search(&Default::default()).unwrap().rows.len(),
        )
    };
    // How long the apply takes, to kill at fractions of it.
    let (dir, mut c, t0) = import_child(&path);
    c.0.wait().unwrap();
    let apply = t0.elapsed();
    let mut s = Account::open(dir.0.clone()).unwrap().open_store().unwrap();
    assert_eq!(counts(&mut s), (1, N));
    // The import plans first, outside the transaction (about half of the
    // apply here), then writes: most kills come in the write.
    let mut cut = None;
    for frac in [0.25f64, 0.6, 0.7, 0.8, 0.9, 0.95] {
        let (dir, mut c, t0) = import_child(&path);
        std::thread::sleep(apply.mul_f64(frac).saturating_sub(t0.elapsed()));
        c.kill();
        let mut s = Account::open(dir.0.clone()).unwrap().open_store().unwrap();
        assert!(integrity_ok(&s));
        let got = counts(&mut s);
        eprintln!("apply of {apply:?} killed at {frac}: {got:?}");
        assert!(got == (0, 0) || got == (1, N), "half imported: {got:?}");
        if got == (0, 0) && cut.is_none() {
            cut = Some((dir, s));
        }
    }
    // A quarter of the apply is inside it unless the timed run was 4
    // times slower than this one.
    let (_dir, mut s) = cut.expect("every kill came after the apply");
    let prepared = inza_core::import::prepare_path(&path).unwrap();
    s.apply_import(&prepared, &Default::default()).unwrap();
    assert_eq!(counts(&mut s), (1, N));
}

/// The file size limit of the export child.
const EXPORT_LIMIT: u64 = 40_000;

/// The disk fills while an export writes its ZIP: the file the learner
/// chose to replace stays whole, and no cut ZIP or temporary file is
/// left in the folder.
#[cfg(unix)]
#[test]
fn a_full_disk_during_an_export_keeps_the_old_file() {
    let dir = TempDir::new();
    let acct = Account::open(dir.0.join("account")).unwrap();
    // About 80 KB of text that does not compress much: over the limit.
    let mut x: u64 = 1;
    let mut pkg = plain_deck("faults/export", "Export", "e", 0);
    pkg.notes = String::from("notes:\n");
    for i in 0..1000 {
        let answer: String = (0..80)
            .map(|_| {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                char::from(b'a' + (x >> 59) as u8 % 26)
            })
            .collect();
        pkg.notes.push_str(&format!(
            "  - {{id: n{i}, type: prompt_response, prompt: P{i}, answer: {answer}}}\n"
        ));
    }
    let prepared = inza_core::import::prepare_path(pkg.write(&dir.0.join("pkg"))).unwrap();
    acct.open_store()
        .unwrap()
        .apply_import(&prepared, &Default::default())
        .unwrap();
    let out_dir = dir.0.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    let out = out_dir.join("export.zip");
    std::fs::write(&out, b"the export of last week").unwrap();
    let mut c = spawn_child("export", &dir.0.join("account"), Some(&out));
    assert!(c.0.wait().unwrap().success(), "the child failed");
    let now = std::fs::read(&out).unwrap();
    assert!(
        now == b"the export of last week",
        "the old export was replaced by {} bytes",
        now.len()
    );
    let left: Vec<_> = std::fs::read_dir(&out_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["export.zip"]);
}

/// Two app instances on one data directory (or the app and the CLI with
/// --data-dir): both write and both sync workers push the one outbox at
/// once. Every change reaches the server once, and a second device gets
/// every card and every answer.
#[test]
fn two_instances_on_one_data_directory_sync_at_once() {
    let Some(srv) = Server::start(&[]) else {
        return;
    };
    let u = user("twice");
    let mut a = Device::new(&srv.proxy.url, &srv.token(&u));
    assert!(a.synced(15.0));
    let acct = Account::open(a.dir.0.clone()).unwrap();
    let (other, mut other_events) =
        crate::sync::start(std::sync::Arc::new(std::sync::Mutex::new(acct)));
    let writers: Vec<_> = [("twice/one", "one"), ("twice/two", "two")]
        .into_iter()
        .enumerate()
        .map(|(i, (id, prefix))| {
            let pkg = plain_deck(id, "Twice", prefix, 200).write(&a.dir.0.join(format!("p{i}")));
            let dir = a.dir.0.clone();
            let handle = if i == 0 {
                a.sync.clone()
            } else {
                other.clone()
            };
            std::thread::spawn(move || {
                let mut s = Account::open(dir).unwrap().open_store().unwrap();
                let prepared = inza_core::import::prepare_path(pkg).unwrap();
                s.apply_import(&prepared, &Default::default()).unwrap();
                handle.now();
                let filter = inza_core::StudyFilter {
                    decks: vec![id.to_string()],
                    tags: Vec::new(),
                };
                // The default limit is 20 new cards a day per deck.
                for n in 0..20 {
                    let q = s.queue(&filter).unwrap();
                    let card =
                        inza_core::sched::next_card(&q, crate::format::now_ms()).expect("a card");
                    s.answer(&card.card_id, inza_core::sched::Grade::Good, 1000, &filter)
                        .unwrap();
                    if n % 5 == 0 {
                        handle.now();
                    }
                }
                handle.now();
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    assert!(
        a.wait(120.0, |s| unacked(s) == 0),
        "unacked: {}",
        unacked(&a.store())
    );
    while other_events.try_recv().is_ok() {}
    drop(other);
    assert!(integrity_ok(&a.store()));
    let mut b = Device::new(&srv.proxy.url, &srv.token(&u));
    let answers = |s: &mut Store| -> u32 {
        s.deck_counts()
            .unwrap()
            .iter()
            .map(|d| d.reviews_today)
            .sum()
    };
    assert!(
        b.wait(120.0, |s| s.search(&Default::default()).unwrap().rows.len()
            == 400
            && answers(s) == 40),
        "{:?}",
        b.log
    );
    assert_eq!(answers(&mut a.store()), 40);
}
