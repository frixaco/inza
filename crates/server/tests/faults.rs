//! Fault tests: a slow, hung, restarted or failing Postgres and MinIO,
//! and slow or broken clients. Postgres and MinIO are reached through a
//! [`Proxy`] that adds latency, holds traffic, or cuts connections.

mod common;

use std::time::{Duration, Instant};

use common::*;
use inza_server::domain::hooks;
use inza_sync::cbor;
use inza_sync::device::Device;
use inza_sync::event::Body;
use inza_sync::types::RecordKey;

const NOTE: u16 = inza_core::schema::DECK;

fn text(s: &str) -> Vec<u8> {
    cbor::enc(ciborium::value::Value::Text(s.into()))
}

fn create(d: &mut Device, id: &str) {
    d.commit(
        vec![Body::RecordCreate {
            key: RecordKey::new(NOTE, id),
            fields: vec![(1, text(id)), (2, text("back"))],
            tags: vec!["t".into()],
        }],
        false,
    )
    .unwrap();
}

/// A server whose Postgres connections go through a proxy.
fn proxied_server() -> (Proxy, TestServer) {
    let proxy = Proxy::start(infra().pg_port.parse().unwrap());
    let (name, _) = new_database();
    let url = proxy.pg_url(&name);
    let ts = TestServer::start_with(Options {
        db: Some((name, url)),
        ..Options::default()
    });
    (proxy, ts)
}

/// A push of 1000 events made one round trip to Postgres per statement,
/// about 13 per event, all while it held the account lock: with 1 ms to the
/// database (a database on another host), 13 s and more. The transaction
/// now caches reads and sends its writes in batches.
#[test]
fn a_large_push_makes_few_round_trips_to_postgres() {
    let (proxy, ts) = proxied_server();
    let tok = ts.token("latency");
    let mut a = device(hooks(), 1);
    create(&mut a, "first");
    sync_done(&mut a, &mut ts.transport(&tok));
    for i in 0..1000 {
        create(&mut a, &format!("n{i}"));
    }
    proxy.set_delay(Duration::from_millis(1));
    let t = Instant::now();
    sync_done(&mut a, &mut ts.transport(&tok));
    let took = t.elapsed();
    proxy.set_delay(Duration::ZERO);
    eprintln!("1000 events took {took:?}");
    assert!(took < Duration::from_secs(8), "1000 events took {took:?}");
    assert_eq!(
        ts.psql("SELECT count(*) FROM events WHERE account_id = 'latency'"),
        "1001"
    );
    let mut b = device(hooks(), 2);
    sync_done(&mut b, &mut ts.transport(&tok));
    assert_eq!(a.confirmed_digest().unwrap(), b.confirmed_digest().unwrap());
}
