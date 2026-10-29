//! `HttpTransport` against the in-memory server through a fake HTTP stack
//! that routes like `crates/server` (methods, paths, `Range`, wire bodies).

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicI64;

use inza_core::deck;
use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::import;
use inza_core::sync::protocol::{Message, RepairReport, SyncRequest};
use inza_core::sync::server::{MemServerStore, Server, ServerConfig};
use inza_core::sync::sim::TestEnv;
use inza_core::sync::types::{AccountId, Epoch};
use inza_core::sync::{cbor, wire};
use inza_core::{ImportChoices, Store, core_hooks, schema};

const T0: i64 = 1_767_268_800_000;

struct Fake {
    server: Rc<RefCell<Server<MemServerStore>>>,
    seen: Rc<RefCell<Vec<String>>>,
}

fn ok<M: Message>(m: &M) -> HttpResponse {
    let b = wire::encode(m);
    HttpResponse {
        status: 200,
        content_type: b.content_type.to_string(),
        body: b.bytes,
        retry_after_ms: None,
    }
}

impl HttpClient for Fake {
    fn request(&mut self, req: HttpRequest) -> Result<HttpResponse, String> {
        self.seen
            .borrow_mut()
            .push(format!("{} {}", req.method, req.path));
        let acct = AccountId("acct".into());
        let mut s = self.server.borrow_mut();
        let body = || {
            assert_eq!(req.method, "POST");
            wire::decode_bytes(req.content_type.unwrap(), &req.body).unwrap()
        };
        Ok(match (req.method, req.path.as_str()) {
            ("POST", "/v1/sync") => {
                let r = SyncRequest::from_cbor(&body()).unwrap();
                ok(&s.handle_sync(&acct, &r, T0).unwrap())
            }
            ("GET", "/v1/snapshot") => ok(&s.snapshot_info(&acct).unwrap()),
            ("GET", "/v1/sync/buckets") => ok(&s.bucket_digests(&acct).unwrap()),
            ("POST", "/v1/sync/buckets") => {
                let v = cbor::from_bytes(&body()).unwrap();
                let ciborium::value::Value::Map(m) = v else {
                    panic!("map")
                };
                let b: Vec<u8> = cbor::as_array(m[0].1.clone())
                    .unwrap()
                    .iter()
                    .map(|b| cbor::as_u64(b).unwrap() as u8)
                    .collect();
                ok(&s.bucket_items(&acct, &b).unwrap())
            }
            ("POST", "/v1/sync/repair") => {
                s.report_repair(&acct, RepairReport::from_cbor(&body()).unwrap());
                HttpResponse {
                    status: 204,
                    content_type: String::new(),
                    body: Vec::new(),
                    retry_after_ms: None,
                }
            }
            ("GET", p) if p.starts_with("/v1/snapshot/") => {
                let hex = &p["/v1/snapshot/".len()..];
                let mut h = [0u8; 32];
                for (i, b) in h.iter_mut().enumerate() {
                    *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap();
                }
                let r = req.range.unwrap();
                let (a, b) = r.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                let (a, b): (u64, u64) = (a.parse().unwrap(), b.parse().unwrap());
                HttpResponse {
                    status: 206,
                    content_type: "application/vnd.sqlite3".into(),
                    body: s.snapshot_range(&acct, &h, a, b - a + 1).unwrap(),
                    retry_after_ms: None,
                }
            }
            (m, p) => panic!("unexpected {m} {p}"),
        })
    }
}

#[test]
fn http_transport_syncs_two_devices() {
    let clock = Arc::new(AtomicI64::new(T0));
    let server = Rc::new(RefCell::new(Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    )));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut t = HttpTransport::new(Fake {
        server: server.clone(),
        seen: seen.clone(),
    });
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let mut b = Store::open_in_memory(TestEnv::new(clock, 2)).unwrap();
    let files =
        deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
            .unwrap();
    a.apply_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
        .unwrap();
    assert!(a.sync(&mut t).unwrap().done);
    assert!(b.sync(&mut t).unwrap().done);
    assert_eq!(b.deck_notes("example/kaishi", false).unwrap().len(), 6);
    assert!(seen.borrow().iter().any(|r| r == "POST /v1/sync"));
}
