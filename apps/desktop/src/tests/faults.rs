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
use crate::state::SyncErrorKind;
use crate::sync::Event;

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

    srv.proxy.set(Mode::Respond(426));
    a.sync.now();
    assert!(a.wait_event(5.0, |e| matches!(
        e,
        Event::Finished(Err(e)) if e.kind == SyncErrorKind::NeedsAction && e.message.contains("Update Inza")
    )));
    a.drain();
    let from = a.log.len();
    std::thread::sleep(Duration::from_secs(3));
    a.drain();
    assert!(
        !a.log[from..].iter().any(|e| matches!(e, Event::Started)),
        "426 waits for the learner: {:?}",
        &a.log[from..]
    );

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
            let acct = Account::open(dir).unwrap();
            let prepared = inza_core::import::prepare_path(pkg).unwrap();
            let mut s = acct.open_store().unwrap();
            s.apply_import(&prepared, &Default::default()).unwrap();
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
    let path = big_deck(3000).write(&prepared_dir.0);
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
    let mut before = unacked(&Account::open(dir.clone()).unwrap().open_store().unwrap());
    assert!(before > 0);
    for wait_ms in [500u64, 2000, 6000, 15000] {
        let mut c = spawn_child("sync", &dir, None);
        std::thread::sleep(Duration::from_millis(wait_ms));
        c.kill();
        let s = Account::open(dir.clone()).unwrap().open_store().unwrap();
        assert!(integrity_ok(&s), "after a kill at {wait_ms} ms");
        let now = unacked(&s);
        assert!(now <= before, "the outbox grew: {before} → {now}");
        eprintln!("killed at {wait_ms} ms: {now} unacked of {before}");
        before = now;
    }
    srv.proxy.delay(0);
    let mut c = spawn_child("sync", &dir, None);
    let end = Instant::now() + Duration::from_secs(240);
    while unacked(&Account::open(dir.clone()).unwrap().open_store().unwrap()) > 0 {
        assert!(Instant::now() < end, "the last start did not finish");
        std::thread::sleep(Duration::from_millis(100));
    }
    c.kill();
    let mut b = Device::new(&srv.proxy.url, &srv.token(&u));
    assert!(
        b.wait(120.0, |s| s.search(&Default::default()).unwrap().rows.len()
            == 3000)
    );
    drop(keep);
}

/// The app is killed in the middle of applying an import: the deck is
/// either not there or complete, never half imported (DECK §11), and the
/// next import works.
#[test]
fn the_app_quits_in_the_middle_of_an_import() {
    // No server needed, but the kill timing needs the slow path of a big
    // deck, so it runs with the server tests.
    if super::server::stack().is_none() {
        return;
    }
    let tmp = TempDir::new();
    let path = big_deck(20000).write(&tmp.0);
    for frac in [0.3f64, 0.6, 0.9] {
        let acct_dir = TempDir::new();
        Account::open(acct_dir.0.clone())
            .unwrap()
            .open_store()
            .unwrap();
        // Time a full import first, to kill at a fraction of it.
        let t0 = Instant::now();
        let mut c = spawn_child("import", &acct_dir.0, Some(&path));
        c.0.wait().unwrap();
        let full = t0.elapsed();
        let mut s = Account::open(acct_dir.0.clone())
            .unwrap()
            .open_store()
            .unwrap();
        assert_eq!(s.search(&Default::default()).unwrap().rows.len(), 20000);
        drop(s);
        let acct_dir = TempDir::new();
        Account::open(acct_dir.0.clone())
            .unwrap()
            .open_store()
            .unwrap();
        let mut c = spawn_child("import", &acct_dir.0, Some(&path));
        std::thread::sleep(full.mul_f64(frac));
        c.kill();
        let mut s = Account::open(acct_dir.0.clone())
            .unwrap()
            .open_store()
            .unwrap();
        assert!(integrity_ok(&s));
        let cards = s.search(&Default::default()).unwrap().rows.len();
        let decks = s.decks().unwrap().len();
        eprintln!("import of {full:?} killed at {frac}: {decks} decks, {cards} cards");
        assert!(
            (decks, cards) == (0, 0) || (decks, cards) == (1, 20000),
            "half imported: {decks} decks, {cards} cards"
        );
        let prepared = inza_core::import::prepare_path(&path).unwrap();
        s.apply_import(&prepared, &Default::default()).unwrap();
        assert_eq!(s.search(&Default::default()).unwrap().rows.len(), 20000);
    }
}
