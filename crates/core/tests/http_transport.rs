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
use inza_core::media::{MediaDownload, MediaSyncOptions, UrlsRequest, UrlsResponse};
use inza_core::sync::media::{
    self, CommitRequest, MediaIndex, MemMediaIndex, MemObjectStore, MissingRequest,
};
use inza_core::sync::protocol::{Message, RepairReport, SyncRequest};
use inza_core::sync::server::{MemServerStore, Server, ServerConfig};
use inza_core::sync::sim::TestEnv;
use inza_core::sync::types::sha256;
use inza_core::sync::types::{AccountId, Epoch};
use inza_core::sync::{cbor, wire};
use inza_core::{ImportChoices, Store, core_hooks, schema};

const T0: i64 = 1_767_268_800_000;

#[derive(Default)]
struct Media {
    idx: MemMediaIndex,
    obj: MemObjectStore,
    uuid: u8,
}

struct Fake {
    server: Rc<RefCell<Server<MemServerStore>>>,
    media: Rc<RefCell<Media>>,
    seen: Rc<RefCell<Vec<String>>>,
}

fn empty(status: u16) -> HttpResponse {
    HttpResponse {
        status,
        content_type: String::new(),
        body: Vec::new(),
        retry_after_ms: None,
    }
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
        let mut guard = self.media.borrow_mut();
        let m = &mut *guard;
        // Presigned URLs are absolute and must not get the server's JWT.
        assert_eq!(
            req.path.starts_with("mem://"),
            req.method != "POST" && !req.path.starts_with("/v1/")
        );
        Ok(match (req.method, req.path.as_str()) {
            ("POST", "/v1/media/missing") => {
                let r = MissingRequest::from_cbor(&body()).unwrap();
                let mut uuid = || {
                    m.uuid += 1;
                    [m.uuid; 16]
                };
                ok(&media::missing(&mut m.idx, &mut m.obj, &acct, &r, T0, &mut uuid).unwrap())
            }
            ("POST", "/v1/media/commit") => {
                let r = CommitRequest::from_cbor(&body()).unwrap();
                for k in &r.staging_keys {
                    if let Some(id) = m.idx.upload(&acct, k).unwrap().and_then(|u| u.multipart_id) {
                        m.obj.complete_multipart(k, &id).unwrap();
                    }
                }
                ok(&media::commit(&mut m.idx, &mut m.obj, &acct, &r, T0).unwrap())
            }
            ("POST", "/v1/media/urls") => {
                let r = UrlsRequest::from_cbor(&body()).unwrap();
                let out =
                    r.0.iter()
                        .map(|h| (*h, media::download_url(&mut m.idx, &mut m.obj, h).unwrap()))
                        .collect();
                ok(&UrlsResponse(out))
            }
            ("PUT", p) => match m.obj.put_url(p, &req.body) {
                Ok(()) => empty(200),
                Err(_) => empty(403),
            },
            ("GET", p) if p.starts_with("mem://") => match m.obj.get_url(p) {
                Some(b) => HttpResponse {
                    status: 200,
                    content_type: "application/octet-stream".into(),
                    body: b,
                    retry_after_ms: None,
                },
                None => empty(404),
            },
            ("POST", "/v1/sync") => {
                let r = SyncRequest::from_cbor(&body()).unwrap();
                ok(&s.handle_sync(&acct, &r, T0).unwrap())
            }
            ("GET", "/v1/snapshot") => ok(&s.snapshot_info(&acct, T0).unwrap()),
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
fn media_upload_prefetch_and_on_demand() {
    let clock = Arc::new(AtomicI64::new(T0));
    let server = Rc::new(RefCell::new(Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    )));
    let media = Rc::new(RefCell::new(Media::default()));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut t = HttpTransport::new(Fake {
        server,
        media: media.clone(),
        seen: seen.clone(),
    });
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let files =
        deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
            .unwrap();
    a.apply_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
        .unwrap();
    // A blob above 16 MiB goes up in parts.
    let big: Vec<u8> = (0..(16 * 1024 * 1024 + 7))
        .map(|i| (i % 251) as u8)
        .collect();
    a.put_media(&big).unwrap();
    let blobs = a.media_status().unwrap().local;
    assert!(blobs >= 3, "{blobs}");
    assert!(a.sync(&mut t).unwrap().done);
    let r = t.sync_media(&mut a, &MediaSyncOptions::default()).unwrap();
    assert_eq!(r.uploaded, blobs, "{r:?}");
    assert!(r.upload_failed.is_empty(), "{r:?}");
    assert!(
        media
            .borrow_mut()
            .idx
            .blob(&sha256(&big))
            .unwrap()
            .unwrap()
            .size
            .is_some()
    );
    assert_eq!(a.media_status().unwrap().pending_upload, 0);
    // Nothing left to upload the second time.
    let r = t.sync_media(&mut a, &MediaSyncOptions::default()).unwrap();
    assert_eq!((r.uploaded, r.already_on_server), (0, 0), "{r:?}");

    // Device B: no download without a request, then one blob on demand,
    // then the prefetch of cards due soon (every fixture card is new).
    let mut b = Store::open_in_memory(TestEnv::new(clock, 2)).unwrap();
    assert!(b.sync(&mut t).unwrap().done);
    assert!(seen.borrow().iter().any(|r| r == "POST /v1/sync"));
    assert_eq!(b.deck_notes("example/kaishi", false).unwrap().len(), 6);
    let missing = b.missing_media().unwrap();
    assert_eq!(missing.len(), blobs - 1);
    let st = b.media_status().unwrap();
    assert_eq!(st.missing, missing.len());
    assert_eq!(st.missing_due_soon, missing.len());
    let r = t.sync_media(&mut b, &MediaSyncOptions::default()).unwrap();
    assert_eq!(r.downloaded, 0);
    let one = t.fetch_media(&mut b, &missing[0]).unwrap().unwrap();
    assert_eq!(inza_core::codec::hex(&sha256(&one)), missing[0]);
    assert_eq!(
        t.fetch_media(&mut b, &inza_core::codec::hex(&[7; 32]))
            .unwrap(),
        None
    );
    let r = t
        .sync_media(
            &mut b,
            &MediaSyncOptions {
                download: MediaDownload::DueSoon,
            },
        )
        .unwrap();
    assert_eq!(r.downloaded, st.missing_due_soon - 1, "{r:?}");
    let r = t
        .sync_media(
            &mut b,
            &MediaSyncOptions {
                download: MediaDownload::All,
            },
        )
        .unwrap();
    assert!(
        r.unavailable.is_empty() && r.download_failed.is_empty(),
        "{r:?}"
    );
    assert!(b.missing_media().unwrap().is_empty());
    for h in &missing {
        let got = b.get_media(h).unwrap().unwrap();
        assert_eq!(&inza_core::codec::hex(&sha256(&got)), h);
    }
    // Downloaded blobs count as on the server: B uploads nothing.
    assert_eq!(b.media_status().unwrap().pending_upload, 0);

    // A corrupted object on the store is refused.
    let h = missing[0].clone();
    let mut c = Store::open_in_memory(TestEnv::new(Arc::new(AtomicI64::new(T0)), 3)).unwrap();
    assert!(c.sync(&mut t).unwrap().done);
    let key = media::blob_key(&inza_core::codec::unhex(&h).unwrap());
    media.borrow_mut().obj.objects.insert(key, b"bad".to_vec());
    assert!(t.fetch_media(&mut c, &h).is_err());
    assert!(!c.has_media(&h).unwrap());
}

/// The live channel (SYNC §8.7) as `crates/server` runs it: requests and
/// replies as binary messages in the §12 wire format, then pushes of new
/// events (bare `SyncOk`) from the socket cursor.
#[test]
fn live_channel_requests_replies_and_pushes() {
    use inza_core::sync::device::Next;
    use inza_core::sync::protocol::{SyncOk, SyncResponse};
    use inza_core::sync::server::LiveHub;
    use inza_core::sync::server::live::end_cursor;

    let clock = Arc::new(AtomicI64::new(T0));
    let acct = AccountId("acct".into());
    let mut server = Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    );
    let mut hub = LiveHub::new();
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let mut b = Store::open_in_memory(TestEnv::new(clock, 2)).unwrap();
    let b_id = b.device().device_id().unwrap();
    // The server side of one socket message: decode, answer, move the
    // socket cursor to the end of the reply.
    let serve = |server: &mut Server<MemServerStore>, hub: &mut LiveHub, msg: &[u8]| {
        let req: SyncRequest = wire::decode(wire::message_content_type(msg), msg).unwrap();
        let resp = server.handle_sync(&acct, &req, T0).unwrap();
        if let SyncResponse::Ok(ok) = &resp {
            hub.synced(&acct, req.device_id, end_cursor(ok));
        }
        wire::encode(&resp).bytes
    };

    // B opens its socket and sends its first request.
    hub.open(&acct, b_id, 0);
    let reply = serve(&mut server, &mut hub, &b.live_request().unwrap());
    assert_eq!(b.live_message(&reply).unwrap(), Next::Done);

    // A imports a deck (large: the push is a zstd frame) and syncs. The
    // server pushes the new events to B's socket.
    let files =
        deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
            .unwrap();
    a.apply_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
        .unwrap();
    let reply = serve(&mut server, &mut hub, &a.live_request().unwrap());
    assert_eq!(a.live_message(&reply).unwrap(), Next::Done);
    let pushes = hub.poll(&mut server, &acct).unwrap();
    assert_eq!(pushes.len(), 1);
    let push = wire::encode(&pushes[0].1).bytes;
    assert_eq!(
        wire::message_content_type(&push),
        wire::CONTENT_TYPE_CBOR_ZSTD
    );
    // A push that does not start at B's cursor is dropped: B runs one POST.
    let mut stale: SyncOk = pushes[0].1.clone();
    stale.from_cursor += 1;
    assert_eq!(
        b.live_message(&wire::encode(&stale).bytes).unwrap(),
        Next::Again
    );
    assert!(b.decks().unwrap().is_empty());
    assert_eq!(b.live_message(&push).unwrap(), Next::Done);
    assert_eq!(b.deck_notes("example/kaishi", false).unwrap().len(), 6);

    // B's own change goes up over the socket; nothing is pushed back to B
    // for it beyond the reply.
    let deck = b.create_deck(None, "Live").unwrap();
    let reply = serve(&mut server, &mut hub, &b.live_request().unwrap());
    assert_eq!(b.live_message(&reply).unwrap(), Next::Done);
    assert_eq!(b.device().unacked().unwrap(), 0);
    assert!(hub.poll(&mut server, &acct).unwrap().is_empty());
    assert!(
        server
            .store
            .events(&acct)
            .iter()
            .any(|e| e.id.device == b_id)
    );
    let mut t = HttpTransport::new(Fake {
        server: Rc::new(RefCell::new(server)),
        media: Default::default(),
        seen: Default::default(),
    });
    assert!(a.sync(&mut t).unwrap().done);
    assert!(a.deck(&deck).is_ok());
}

/// The media sync as steps (the web worker's API): the store stays free
/// between steps, so other reads and writes run while transfers are in
/// flight, and the result is the same as the blocking call.
#[test]
fn media_sync_steps_leave_the_store_free() {
    let clock = Arc::new(AtomicI64::new(T0));
    let server = Rc::new(RefCell::new(Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    )));
    let media = Rc::new(RefCell::new(Media::default()));
    let fake = || Fake {
        server: server.clone(),
        media: media.clone(),
        seen: Rc::new(RefCell::new(Vec::new())),
    };
    let mut t = HttpTransport::new(fake());
    let mut http = fake();
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let files =
        deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
            .unwrap();
    a.apply_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
        .unwrap();
    let blobs = a.media_status().unwrap().local;
    assert!(a.sync(&mut t).unwrap().done);

    let mut m = a.media_sync(&MediaSyncOptions::default()).unwrap();
    let mut steps = 0;
    loop {
        let reqs = m.next(&mut a).unwrap();
        if reqs.is_empty() {
            break;
        }
        // While the requests are in flight: a write and a read.
        a.put_media(format!("between step {steps}").as_bytes())
            .unwrap();
        assert!(a.media_status().unwrap().local > blobs);
        let rs = reqs.into_iter().map(|r| http.request(r)).collect();
        m.answer(&mut a, rs).unwrap();
        steps += 1;
    }
    assert!(m.is_done() && steps >= 3, "{steps}");
    let r = m.into_report();
    assert_eq!(r.uploaded, blobs, "{r:?}");
    assert!(r.upload_failed.is_empty(), "{r:?}");
    // The blobs added between steps wait for the next sync.
    assert_eq!(a.media_status().unwrap().pending_upload, steps);
    let r = t.sync_media(&mut a, &MediaSyncOptions::default()).unwrap();
    assert_eq!(r.uploaded, steps, "{r:?}");

    // Device B: one blob on demand, then all, as steps.
    let mut b = Store::open_in_memory(TestEnv::new(clock, 2)).unwrap();
    assert!(b.sync(&mut t).unwrap().done);
    let missing = b.missing_media().unwrap();
    let mut run = |b: &mut Store, mut m: inza_core::media::MediaSync| {
        loop {
            let reqs = m.next(b).unwrap();
            if reqs.is_empty() {
                return m.into_report();
            }
            let rs = reqs.into_iter().map(|r| http.request(r)).collect();
            m.answer(b, rs).unwrap();
        }
    };
    let f = b.media_fetch(&missing[0]).unwrap();
    let r = run(&mut b, f);
    assert_eq!(r.downloaded, 1, "{r:?}");
    assert!(b.has_media(&missing[0]).unwrap());
    // A blob the server lacks: done, reported, nothing stored.
    let none = inza_core::codec::hex(&[7; 32]);
    let f = b.media_fetch(&none).unwrap();
    assert_eq!(run(&mut b, f).unavailable, vec![none]);
    let all = b
        .media_sync(&MediaSyncOptions {
            download: MediaDownload::All,
        })
        .unwrap();
    let r = run(&mut b, all);
    assert_eq!(r.downloaded, missing.len() - 1, "{r:?}");
    assert!(b.missing_media().unwrap().is_empty());
    // Asking again before the answer is a clear error.
    let mut m = a.media_sync(&MediaSyncOptions::default()).unwrap();
    a.put_media(b"one more").unwrap();
    let mut m2 = a.media_sync(&MediaSyncOptions::default()).unwrap();
    assert!(!m2.next(&mut a).unwrap().is_empty());
    assert!(m2.next(&mut a).is_err());
    assert!(m.next(&mut a).unwrap().is_empty());
}

/// The main sync as steps (the web worker's API): a push and pull, a
/// snapshot after a server restore, and a bucket repair, each one request
/// at a time with the store free between steps.
#[test]
fn sync_steps_leave_the_store_free() {
    let clock = Arc::new(AtomicI64::new(T0));
    let server = Rc::new(RefCell::new(Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    )));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let mut http = Fake {
        server: server.clone(),
        media: Default::default(),
        seen: seen.clone(),
    };
    let mut a = Store::open_in_memory(TestEnv::new(clock.clone(), 1)).unwrap();
    let files =
        deck::load_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi"))
            .unwrap();
    a.apply_import(&import::prepare(&files).unwrap(), &ImportChoices::default())
        .unwrap();
    // Runs a job; between steps the store reads, and writes once.
    let run = |s: &mut Store, http: &mut Fake| {
        let mut job = s.sync_job();
        let mut steps = 0;
        while let Some(req) = job.next(s).unwrap() {
            assert!(req.path.starts_with("/v1/"), "{}", req.path);
            // One request at a time.
            assert!(job.next(s).is_err());
            if steps == 0 {
                s.create_deck(None, "Between steps").unwrap();
            }
            assert!(!s.decks().unwrap().is_empty());
            steps += 1;
            let r = http.request(req);
            job.answer(s, r).unwrap();
        }
        assert!(job.is_done());
        // The deck made between the steps went up in a later round.
        assert_eq!(s.device().unacked().unwrap(), 0);
        job.report().clone()
    };
    let r = run(&mut a, &mut http);
    assert!(r.done && r.rounds == 2, "{r:?}");
    let mut t = HttpTransport::new(Fake {
        server: server.clone(),
        media: Default::default(),
        seen: Default::default(),
    });
    assert!(a.sync(&mut t).unwrap().done);
    let mut b = Store::open_in_memory(TestEnv::new(clock.clone(), 2)).unwrap();
    assert!(b.sync(&mut t).unwrap().done);
    assert_eq!(b.decks().unwrap(), a.decks().unwrap());

    // A server restore on a new epoch: A installs a snapshot in steps and
    // sends its lost events again.
    let backup = server.borrow().store.clone();
    a.create_deck(None, "Lost on the server").unwrap();
    assert!(a.sync(&mut t).unwrap().done);
    {
        let mut s = server.borrow_mut();
        s.store = backup;
        s.store.set_epoch(Epoch([2; 16]));
        s.clear_caches();
    }
    seen.borrow_mut().clear();
    let r = run(&mut a, &mut http);
    assert!(r.done && r.snapshots >= 1, "{r:?}");
    assert!(seen.borrow().iter().any(|r| r == "GET /v1/snapshot"));
    assert!(a.sync(&mut t).unwrap().done);
    assert!(b.sync(&mut t).unwrap().done);
    assert_eq!(b.decks().unwrap(), a.decks().unwrap());

    // A confirmed value drifts (a bug that kept the bucket digest
    // consistent): the job repairs the bucket and reports it.
    let key = schema::deck_key("example/kaishi");
    let c = a.device().connection();
    c.execute(
        "UPDATE c_fields SET value=?1 WHERE rtype=?2 AND id=?3 AND field=(SELECT min(field) FROM c_fields WHERE rtype=?2 AND id=?3)",
        rusqlite::params![inza_core::codec::enc(&"drifted"), key.rtype, key.id.0.clone()],
    )
    .unwrap();
    let bucket = key.bucket();
    let d = a.device().confirmed_dump().unwrap().digests(schema::CARD)[bucket as usize];
    c.execute(
        "INSERT OR REPLACE INTO c_digest(bucket, digest) VALUES (?1, ?2)",
        rusqlite::params![bucket, d.0.to_vec()],
    )
    .unwrap();
    seen.borrow_mut().clear();
    let r = run(&mut a, &mut http);
    assert!(r.done && r.repairs == 1, "{r:?}");
    assert!(seen.borrow().iter().any(|r| r == "POST /v1/sync/repair"));
    assert_eq!(server.borrow().repairs.len(), 1);
    assert_eq!(a.device().check_digest().unwrap(), None);
    assert!(a.sync(&mut t).unwrap().done);
    assert!(b.sync(&mut t).unwrap().done);
    assert_eq!(b.decks().unwrap(), a.decks().unwrap());

    // A failed request ends the job with the error; the next job runs.
    let mut job = a.sync_job();
    job.next(&mut a).unwrap().unwrap();
    assert!(job.answer(&mut a, Err("offline".into())).is_err());
    assert!(job.next(&mut a).unwrap().is_none());
    assert!(run(&mut a, &mut http).done);
}
