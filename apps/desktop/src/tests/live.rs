//! The live channel (SYNC §8.7) against a real server, with two devices
//! of one account in separate data directories: pushes arrive without a
//! poll, and a socket that closes, goes half-open, or loses its server
//! falls back to `POST /v1/sync` and opens again.

use std::time::{Duration, Instant};

use super::server::{Device, Server, user};
use super::{Pkg, plain_deck};
use crate::state::SyncErrorKind;
use crate::sync::Event;

/// Imports `pkg` on `dev` (as the app's import does) and syncs at once.
pub fn import(dev: &Device, pkg: &Pkg) {
    let path = pkg.write(&dev.dir.0.join("packages"));
    let prepared = inza_core::import::prepare_path(path).unwrap();
    dev.store()
        .apply_import(&prepared, &Default::default())
        .unwrap();
    dev.sync.now();
}

/// Two signed-in devices of a new account, each with its socket open: the
/// first sync, then the round that registers the socket. And the user.
pub fn pair(srv: &Server) -> (Device, Device, String) {
    let u = user("live");
    let mut a = Device::new(&srv.proxy.url, &srv.token(&u));
    let mut b = Device::new(&srv.proxy.url, &srv.token(&u));
    for d in [&mut a, &mut b] {
        assert!(
            d.successes(2, 15.0),
            "first sync and the socket's first round: {:?}",
            d.log
        );
    }
    (a, b, u)
}

/// Whether the device got the change from a push: a sync finished with no
/// sync round started since `from` (a round sends `Started`). The store has
/// the change a moment before the event comes.
fn pushed(dev: &mut Device, from: usize) -> bool {
    dev.wait_event(2.0, |e| matches!(e, Event::Finished(_)));
    let since = &dev.log[from..];
    !since.iter().any(|e| matches!(e, Event::Started))
        && since.iter().any(|e| matches!(e, Event::Finished(Ok(()))))
}

#[test]
fn a_change_reaches_the_other_device_by_push() {
    let Some(srv) = Server::start(&[]) else {
        return;
    };
    let (a, mut b, _) = pair(&srv);
    let from = b.log.len();
    let t0 = Instant::now();
    import(&a, &plain_deck("live/one", "One", "one", 3));
    assert!(
        b.wait(5.0, |s| s.decks().unwrap().len() == 1),
        "{:?}",
        b.log
    );
    let took = t0.elapsed();
    eprintln!("live push: import on A to the deck on B in {took:?}");
    assert!(
        pushed(&mut b, from),
        "B synced by itself: {:?}",
        &b.log[from..]
    );
    // SYNC §1: under 2 seconds to another online device.
    assert!(took < Duration::from_secs(2), "{took:?}");

    // And back: a change on B reaches A.
    let mut a = a;
    a.drain();
    let from = a.log.len();
    import(&b, &plain_deck("live/two", "Two", "two", 2));
    assert!(a.wait(5.0, |s| s.decks().unwrap().len() == 2));
    assert!(pushed(&mut a, from), "{:?}", &a.log[from..]);
}

/// The proxy closes every connection and refuses new ones for a moment:
/// the device falls back to POST (Offline while the server is away), then
/// opens the socket again, and pushes arrive again.
#[test]
fn a_closed_socket_falls_back_to_post_and_opens_again() {
    let Some(srv) = Server::start(&[]) else {
        return;
    };
    let (a, mut b, _) = pair(&srv);
    srv.proxy.set(super::server::Mode::Refuse);
    srv.proxy.cut();
    assert!(
        b.wait_event(
            5.0,
            |e| matches!(e, Event::Finished(Err(e)) if e.kind == SyncErrorKind::Offline)
        ),
        "{:?}",
        b.log
    );
    srv.proxy.set(super::server::Mode::Pass);
    // The POST backoff (1 s, 2 s, …) and the socket's.
    assert!(b.synced(10.0), "{:?}", b.log);
    assert!(b.synced(10.0), "the socket again: {:?}", b.log);
    let from = b.log.len();
    import(&a, &plain_deck("live/cut", "Cut", "cut", 2));
    assert!(b.wait(5.0, |s| s.decks().unwrap().len() == 1));
    assert!(pushed(&mut b, from), "{:?}", &b.log[from..]);
}

/// The socket stops forwarding without a close (half-open): the device
/// notices within the dead-socket time (2 s in tests, 40 s in the app),
/// changes still arrive over POST, and a new socket carries pushes.
#[test]
fn a_half_open_socket_is_noticed_and_replaced() {
    let Some(srv) = Server::start(&[]) else {
        return;
    };
    let (a, mut b, _) = pair(&srv);
    let opened = srv.proxy.accepted();
    let ok = |d: &Device| {
        d.log
            .iter()
            .filter(|e| matches!(e, Event::Finished(Ok(()))))
            .count()
    };
    let before = ok(&b);
    srv.proxy.stall();
    // The dead socket goes, a POST runs, and a new socket opens.
    let t0 = Instant::now();
    assert!(
        b.wait(10.0, |_| srv.proxy.accepted() >= opened + 2),
        "no new connection: {:?}",
        b.log
    );
    eprintln!("half-open socket replaced after {:?}", t0.elapsed());
    // The POST, then the new socket's first round: then it gets pushes.
    assert!(b.successes(before + 2, 10.0), "{:?}", b.log);
    let from = b.log.len();
    import(&a, &plain_deck("live/stall", "Stall", "stall", 2));
    assert!(
        b.wait(8.0, |s| s.decks().unwrap().len() == 1),
        "{:?}",
        b.log
    );
    assert!(pushed(&mut b, from), "{:?}", &b.log[from..]);
}

/// The server restarts: both devices lose their sockets and sync again
/// when it is back, and pushes work on the new sockets. The dev issuer
/// makes a new key at each start, so its old tokens fail (401: the app asks
/// to sign in again) and both devices sign in again first.
#[test]
fn the_server_restarts() {
    let Some(mut srv) = Server::start(&[]) else {
        return;
    };
    let (mut a, mut b, u) = pair(&srv);
    srv.restart();
    for d in [&mut a, &mut b] {
        assert!(
            d.wait_event(15.0, |e| matches!(
                e,
                Event::Finished(Err(e)) if e.kind == SyncErrorKind::NeedsAction
            )),
            "{:?}",
            d.log
        );
        let n = d
            .log
            .iter()
            .filter(|e| matches!(e, Event::Finished(Ok(()))))
            .count();
        d.sync.sign_in(u.clone(), 1);
        assert!(d.wait_event(10.0, |e| matches!(e, Event::SignedIn(1, Ok(())))));
        assert!(
            d.successes(n + 2, 15.0),
            "sync and socket again: {:?}",
            d.log
        );
    }
    a.drain();
    let from = b.log.len();
    import(&a, &plain_deck("live/restart", "Restart", "restart", 2));
    assert!(
        b.wait(8.0, |s| s.decks().unwrap().len() == 1),
        "{:?}",
        b.log
    );
    assert!(pushed(&mut b, from), "{:?}", &b.log[from..]);
}

/// The token expires while the socket is open: the server closes it with
/// 4001, and the device opens it again at once with the token the next
/// sync refreshes. The server still takes an old token for requests for its
/// clock leeway (30 s), but a socket with it closes at once; with no
/// refresh token, the reconnects back off instead of looping.
#[test]
fn an_expired_token_closes_the_socket_without_a_reconnect_loop() {
    let Some(srv) = Server::start(&[]) else {
        return;
    };
    let u = user("expire");
    let mut b = Device::new(&srv.proxy.url, &srv.token_for(&u, 3));
    assert!(b.synced(10.0));
    let accepted = srv.proxy.accepted();
    std::thread::sleep(Duration::from_secs(10));
    b.drain();
    // A POST and a socket at the 4001, then at most a few more with the
    // 1 s, 2 s, 4 s backoff.
    let n = srv.proxy.accepted() - accepted;
    assert!(n <= 8, "{n} new connections: {:?}", b.log);
}

/// The worker does not read the socket while a long `POST` or media
/// transfer runs. A socket left alone longer than the dead-socket time is
/// not dead: the next poll pings it and waits again.
#[test]
fn a_socket_left_unread_during_a_long_sync_stays_open() {
    let Some(srv) = Server::start(&[]) else {
        return;
    };
    let token = srv.token(&user("unread"));
    let mut live = crate::live::Live::connect(&srv.direct, &token).unwrap();
    std::thread::sleep(crate::live::DEAD_AFTER + Duration::from_millis(500));
    assert_eq!(live.poll(), Ok(None));
    // A ping goes out and the server answers it, again and again.
    let end = Instant::now() + crate::live::DEAD_AFTER * 2;
    while Instant::now() < end {
        assert_eq!(live.poll(), Ok(None));
        std::thread::sleep(Duration::from_millis(20));
    }
}
