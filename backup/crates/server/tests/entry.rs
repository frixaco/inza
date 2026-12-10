//! The API and MCP entry points end to end, against Postgres 17 and MinIO in
//! Docker: two devices (inza-core stores, as in the CLI) import and sync the
//! DECK_DESIGN §13 example; an rmcp client lists tools, reads due cards,
//! creates a note twice with one idempotency key, gets validator errors,
//! reads the format rules, undoes, and deletes review history with a
//! confirmation token; the devices see every change after a sync.
//!
//! Media (SYNC_DESIGN §10) through inza-core's `HttpTransport`: device A
//! uploads the example's blobs, device B downloads every one with matching
//! hashes, and another account that knows the hashes (and even references
//! them) gets no URL until it uploads the bytes itself.

mod common;

use std::path::Path;

use common::*;
use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::sync::device::SystemEnv;
use inza_core::sync::types::{hex, sha256};
use inza_core::{ImportChoices, MediaDownload, MediaSyncOptions, MediaSyncReport, Store, import};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ReadResourceRequestParams, ResourceContents};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};

const DECK: &str = "example/kaishi";

struct Http {
    base: String,
    token: String,
    http: reqwest::blocking::Client,
}

impl HttpClient for Http {
    fn request(&mut self, req: HttpRequest) -> Result<HttpResponse, String> {
        // Presigned media URLs are absolute: no base URL, no JWT.
        let absolute = req.is_absolute();
        let url = if absolute {
            req.path.clone()
        } else {
            format!("{}{}", self.base, req.path)
        };
        let mut b = match req.method {
            "GET" => self.http.get(url),
            "PUT" => self.http.put(url).body(req.body),
            _ => self.http.post(url).body(req.body),
        };
        if !absolute {
            b = b.bearer_auth(&self.token);
        }
        if let Some(ct) = req.content_type {
            b = b.header("content-type", ct);
        }
        if let Some(r) = req.range {
            b = b.header("range", r);
        }
        let r = b.send().map_err(|e| e.to_string())?;
        let status = r.status().as_u16();
        let content_type = r
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        Ok(HttpResponse {
            status,
            content_type,
            body: r.bytes().map_err(|e| e.to_string())?.to_vec(),
            retry_after_ms: None,
        })
    }
}

fn store() -> Store {
    Store::open_in_memory(Box::new(SystemEnv::default())).unwrap()
}

fn transport(ts: &TestServer, token: &str) -> HttpTransport<Http> {
    HttpTransport::new(Http {
        base: ts.url.clone(),
        token: token.into(),
        http: ts.http.clone(),
    })
}

fn sync(s: &mut Store, ts: &TestServer, token: &str) {
    let r = s.sync(&mut transport(ts, token)).expect("sync");
    assert!(r.done, "{r:?}");
    assert_eq!(r.repairs, 0, "a digest repair is a bug");
}

/// Media sync through inza-core (SYNC_DESIGN §10), as every client does.
fn sync_media(
    s: &mut Store,
    ts: &TestServer,
    token: &str,
    download: MediaDownload,
) -> MediaSyncReport {
    let r = transport(ts, token)
        .sync_media(s, &MediaSyncOptions { download })
        .expect("media sync");
    assert!(
        r.upload_failed.is_empty() && r.download_failed.is_empty() && r.too_large.is_empty(),
        "{r:?}"
    );
    r
}

/// Every local blob of a store: sha256 hex → bytes.
fn blobs(s: &Store) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut st = s
        .device()
        .connection()
        .prepare("SELECT bytes FROM core_media")
        .unwrap();
    let all: Vec<Vec<u8>> = st
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    all.into_iter().map(|b| (hex(&sha256(&b)), b)).collect()
}

type Client = RunningService<RoleClient, ()>;

async fn mcp(ts_url: &str, token: &str) -> Client {
    let cfg = StreamableHttpClientTransportConfig::with_uri(format!("{ts_url}/mcp"))
        .auth_header(token.to_string());
    ().serve(StreamableHttpClientTransport::from_config(cfg))
        .await
        .expect("mcp client")
}

/// Calls a tool; returns `(is_error, structured content, text)`.
async fn call(c: &Client, name: &str, args: Value) -> (bool, Value, String) {
    let Value::Object(m) = args else {
        panic!("object")
    };
    let r = c
        .call_tool(CallToolRequestParams::new(name.to_string()).with_arguments(m))
        .await
        .expect("call_tool");
    let text = r
        .content
        .iter()
        .filter_map(|b| b.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n");
    // Arrays have no structured content (it must be an object): the text is
    // the same JSON.
    let v = r
        .structured_content
        .unwrap_or_else(|| serde_json::from_str(&text).unwrap_or(Value::Null));
    (r.is_error == Some(true), v, text)
}

fn fixture() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../deck/tests/fixtures/kaishi")
}

#[test]
fn devices_api_and_mcp_share_one_account() {
    let ts = TestServer::start();
    let tok = ts.token("alice");

    // Device A imports the §13 example and syncs; device B sees the deck.
    let mut a = store();
    let prepared = import::prepare_path(fixture()).unwrap();
    a.apply_import(&prepared, &ImportChoices::default())
        .unwrap();
    sync(&mut a, &ts, &tok);
    sync_media(&mut a, &ts, &tok, MediaDownload::None);
    let mut b = store();
    sync(&mut b, &ts, &tok);
    assert_eq!(b.deck_notes(DECK, false).unwrap().len(), 6);

    // MCP without a token: 401 with the protected resource metadata URL.
    let r = ts
        .http
        .post(format!("{}/mcp", ts.url))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let wa = r
        .headers()
        .get("www-authenticate")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        wa.contains(&format!(
            "resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
            ts.url
        )),
        "{wa}"
    );

    let url = ts.url.clone();
    let client = ts.rt.block_on(mcp(&url, &tok));
    let key = ts.rt.block_on(async {
        let tools = client.list_all_tools().await.unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
        for n in ["list_decks", "due_cards", "review_history", "stats", "create_note", "import_package", "export_deck", "undo", "delete_review_history"] {
            assert!(names.contains(&n), "missing tool {n}: {names:?}");
        }
        let create = tools.iter().find(|t| t.name == "create_note").unwrap();
        assert!(create.description.as_deref().unwrap().contains("Example"));
        assert!(create.input_schema["required"].as_array().unwrap().contains(&json!("idempotency_key")));

        let (err, due, _) = call(&client, "due_cards", json!({"decks": [DECK]})).await;
        assert!(!err, "{due}");
        assert_eq!(due["counts"]["new"], 7, "{due}");
        assert_eq!(due["cards"][0]["front"], "Symbol for oxygen?");

        // The format rules resource.
        let rules = client.read_resource(ReadResourceRequestParams::new("inza://format-rules")).await.unwrap();
        let ResourceContents::TextResourceContents { text, .. } = &rules.contents[0] else { panic!("text") };
        assert!(text.contains("data-cloze"));

        // Same validator errors as `inza deck check`.
        let bad = json!({"deck": DECK, "idempotency_key": "bad-1",
            "note": {"id": "bad", "type": "prompt_response", "prompt": "<p class=\"x\">Q</p>", "answer": "A"}});
        let (err, v, text) = call(&client, "create_note", bad).await;
        assert!(err, "{v}");
        assert_eq!(v["kind"], "deck");
        assert!(v["problems"][0]["code"].as_str().unwrap().starts_with("html."), "{v}");
        assert!(text.contains("fix:") || text.contains("class"), "{text}");

        // One idempotency key, two calls: one note.
        let args = json!({"deck": DECK, "idempotency_key": "create-paris-1",
            "note": {"id": "paris", "type": "prompt_response", "prompt": "Capital of France?", "answer": "Paris", "tags": ["geo"]}});
        let (err, r1, _) = call(&client, "create_note", args.clone()).await;
        assert!(!err, "{r1}");
        assert_eq!(r1["result"]["key"], "example/kaishi:paris");
        assert!(r1["changes"]["undo_id"].is_i64(), "{r1}");
        let (err, r2, _) = call(&client, "create_note", args).await;
        assert!(!err, "{r2}");
        assert_eq!(r2["replayed"], true);
        assert_eq!(r2["result"], r1["result"]);
        let (_, notes, _) = call(&client, "list_notes", json!({"deck": DECK, "tag": "geo"})).await;
        assert_eq!(notes["total"], 1, "{notes}");
        r1["result"]["key"].as_str().unwrap().to_string()
    });

    // The devices see the new note after a sync.
    sync(&mut a, &ts, &tok);
    sync(&mut b, &ts, &tok);
    assert_eq!(b.note(&key).unwrap().status, inza_core::RecordStatus::Live);
    assert_eq!(b.deck_notes(DECK, false).unwrap().len(), 7);

    // Undo through MCP: the note is gone on the devices after a sync.
    ts.rt.block_on(async {
        let (err, u, _) = call(&client, "undo", json!({"idempotency_key": "undo-1"})).await;
        assert!(!err, "{u}");
        assert_eq!(u["undone"], "Add note");
        let (_, decks, _) = call(&client, "list_decks", json!({})).await;
        assert_eq!(decks[0]["notes"], 6, "{decks}");
    });
    sync(&mut b, &ts, &tok);
    assert_eq!(b.deck_notes(DECK, false).unwrap().len(), 6);
    assert_eq!(
        b.note(&key).unwrap().status,
        inza_core::RecordStatus::Deleted
    );

    // A review on device A; MCP sees the history, and deleting it needs a
    // confirmation token from a dry run.
    let card = "example/kaishi:oxygen:";
    a.answer(
        card,
        inza_core::sched::Grade::Good,
        1500,
        &Default::default(),
    )
    .unwrap();
    sync(&mut a, &ts, &tok);
    ts.rt.block_on(async {
        let (_, h, _) = call(&client, "review_history", json!({"card": card})).await;
        assert_eq!(h["cards"][0]["reviews"].as_array().unwrap().len(), 1, "{h}");
        let args = json!({"card": card, "idempotency_key": "hist-1"});
        let (err, dry, _) = call(&client, "delete_review_history", args.clone()).await;
        assert!(!err, "{dry}");
        assert_eq!(dry["dry_run"], true);
        let token = dry["confirm_token"].as_str().unwrap().to_string();
        // A token for other arguments is refused.
        let (err, _, _) = call(
            &client,
            "delete_review_history",
            json!({"note": "example/kaishi:oxygen", "confirm": token, "idempotency_key": "hist-2"}),
        )
        .await;
        assert!(err);
        let (err, dry2, _) = call(&client, "delete_review_history", args.clone()).await;
        assert!(!err);
        let token = dry2["confirm_token"].as_str().unwrap().to_string();
        let mut real = args;
        real["confirm"] = json!(token);
        real["idempotency_key"] = json!("hist-3");
        let (err, done, _) = call(&client, "delete_review_history", real).await;
        assert!(!err, "{done}");
        assert_eq!(done["result"]["deleted_reviews"], 1);
        let (_, h, _) = call(&client, "review_history", json!({"card": card})).await;
        assert_eq!(h["cards"][0]["reviews"].as_array().unwrap().len(), 0, "{h}");
    });
    sync(&mut a, &ts, &tok);
    assert!(a.card_history(card).unwrap().is_empty());

    // Export through MCP keeps every ID; import through MCP with a preview.
    ts.rt.block_on(async {
        let (err, ex, _) = call(&client, "export_deck", json!({"deck": DECK})).await;
        assert!(!err, "{ex}");
        let yaml = ex["files"]["notes/kaishi.yaml"].as_str().unwrap();
        assert!(yaml.contains("rust-borrow-scope"));
        let files = json!({"deck.yaml": "format: open-deck\nid: me/chem\ntitle: Chemistry\n",
                           "notes/a.yaml": "notes:\n  - {id: oxygen, type: prompt_response, prompt: Symbol for oxygen?, answer: O}\n"});
        let (err, pv, _) = call(&client, "import_package", json!({"files": files, "preview": true, "idempotency_key": "imp-0"})).await;
        assert!(!err, "{pv}");
        assert_eq!(pv["preview"]["added"], json!(["oxygen"]));
        let (err, r, _) = call(&client, "import_package", json!({"files": files, "idempotency_key": "imp-1"})).await;
        assert!(!err, "{r}");
        let (_, s, _) = call(&client, "set_deck_settings", json!({"deck": "me/chem", "settings": {"new_per_day": 7, "bury_new": true}, "idempotency_key": "set-1"})).await;
        assert_eq!(s["result"]["settings"]["preset"]["new_per_day"], 7, "{s}");
    });
    sync(&mut b, &ts, &tok);
    assert_eq!(b.deck_notes("me/chem", false).unwrap().len(), 1);
    assert_eq!(b.deck_preset("me/chem").unwrap().preset.new_per_day, 7);
    ts.rt.block_on(async { client.cancel().await.ok() });

    // The API: the same tools over JSON, and core ops with Idempotency-Key.
    let post = |path: &str, key: Option<&str>, body: Value| {
        let mut r = ts
            .http
            .post(format!("{}{path}", ts.url))
            .bearer_auth(&tok)
            .json(&body);
        if let Some(k) = key {
            r = r.header("idempotency-key", k);
        }
        let r = r.send().unwrap();
        (r.status().as_u16(), r.json::<Value>().unwrap())
    };
    let (st, decks) = post("/v1/api/tools/list_decks", None, json!({}));
    assert_eq!(st, 200, "{decks}");
    assert_eq!(decks.as_array().unwrap().len(), 2);
    let (st, r1) = post(
        "/v1/api/ops/create_deck",
        Some("api-deck-1"),
        json!({"id": "me/api", "title": "From the API"}),
    );
    assert_eq!(st, 200, "{r1}");
    let (_, r2) = post(
        "/v1/api/ops/create_deck",
        Some("api-deck-1"),
        json!({"id": "me/api", "title": "From the API"}),
    );
    assert_eq!(r2["replayed"], true);
    let (st, e) = post(
        "/v1/api/ops/create_deck",
        None,
        json!({"id": "me/api", "title": "again"}),
    );
    assert_eq!(st, 422, "{e}");
    let (st, e) = post(
        "/v1/api/tools/create_note",
        None,
        json!({"deck": "me/api", "note": "{}"}),
    );
    assert_eq!(st, 422, "{e}");
    assert!(e["message"].as_str().unwrap().contains("idempotency_key"));
    sync(&mut b, &ts, &tok);
    assert_eq!(b.deck("me/api").unwrap().title, "From the API");
}

#[test]
fn media_syncs_through_core_and_stays_in_the_account() {
    let ts = TestServer::start();
    let tok = ts.token("alice");

    // Device A imports the §13 example, syncs events, then media.
    let mut a = store();
    a.apply_import(
        &import::prepare_path(fixture()).unwrap(),
        &ImportChoices::default(),
    )
    .unwrap();
    let local = blobs(&a);
    assert!(local.len() >= 2, "{local:?}");
    sync(&mut a, &ts, &tok);
    let r = sync_media(&mut a, &ts, &tok, MediaDownload::None);
    assert_eq!(r.uploaded, local.len(), "{r:?}");
    assert_eq!(a.media_status().unwrap().pending_upload, 0);
    let r = sync_media(&mut a, &ts, &tok, MediaDownload::None);
    assert_eq!((r.uploaded, r.already_on_server), (0, 0), "{r:?}");

    // Device B: placeholders until media sync, then every blob, checked.
    let mut b = store();
    sync(&mut b, &ts, &tok);
    let missing = b.missing_media().unwrap();
    assert_eq!(missing.len(), local.len());
    let st = b.media_status().unwrap();
    assert_eq!(
        (st.missing, st.missing_due_soon),
        (local.len(), local.len()),
        "{st:?}"
    );
    let one = transport(&ts, &tok)
        .fetch_media(&mut b, &missing[0])
        .unwrap()
        .expect("on demand");
    assert_eq!(one, local[&missing[0]]);
    let r = sync_media(&mut b, &ts, &tok, MediaDownload::DueSoon);
    assert_eq!(r.downloaded, local.len() - 1, "{r:?}");
    assert!(r.unavailable.is_empty(), "{r:?}");
    assert!(b.missing_media().unwrap().is_empty());
    assert_eq!(blobs(&b), local);
    // Downloaded blobs are on the server: B has nothing to upload.
    assert_eq!(b.media_status().unwrap().pending_upload, 0);

    // The account reads its blobs both ways.
    let h = missing[0].clone();
    let no_redirect = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let get = |token: &str| {
        no_redirect
            .get(format!("{}/v1/media/{h}", ts.url))
            .bearer_auth(token)
            .send()
            .unwrap()
    };
    let r = get(&tok);
    assert_eq!(r.status(), 302);
    let got = ts
        .http
        .get(r.headers()["location"].to_str().unwrap())
        .send()
        .unwrap()
        .bytes()
        .unwrap();
    assert_eq!(hex(&sha256(&got)), h);

    // Account B knows every hash: no URL, not even a hint that they exist.
    let mallory = ts.token("mallory");
    let hashes: Vec<[u8; 32]> = local
        .keys()
        .map(|k| inza_core::codec::unhex(k).unwrap())
        .collect();
    let urls = |token: &str| -> Vec<Option<String>> {
        let u: inza_core::media::UrlsResponse = ts
            .call(
                token,
                "/v1/media/urls",
                &inza_core::media::UrlsRequest(hashes.clone()),
            )
            .unwrap();
        u.0.into_iter().map(|(_, u)| u).collect()
    };
    assert!(urls(&tok).iter().all(Option::is_some));
    assert!(urls(&mallory).iter().all(Option::is_none));
    assert_eq!(get(&mallory).status(), 404);
    let bogus = hex(&[9; 32]);
    assert_eq!(
        no_redirect
            .get(format!("{}/v1/media/{bogus}", ts.url))
            .bearer_auth(&mallory)
            .send()
            .unwrap()
            .status(),
        404
    );

    // It references the blobs in its own notes but never had the bytes (a
    // note can name any hash): still no URL.
    let mut m = store();
    m.apply_import(
        &import::prepare_path(fixture()).unwrap(),
        &ImportChoices::default(),
    )
    .unwrap();
    sync(&mut m, &ts, &mallory);
    m.device()
        .connection()
        .execute("DELETE FROM core_media", [])
        .unwrap();
    let r = sync_media(&mut m, &ts, &mallory, MediaDownload::All);
    assert_eq!((r.uploaded, r.downloaded), (0, 0), "{r:?}");
    assert_eq!(r.unavailable.len(), local.len(), "{r:?}");
    assert!(urls(&mallory).iter().all(Option::is_none));
    assert_eq!(get(&mallory).status(), 404);
    assert_eq!(
        transport(&ts, &mallory).fetch_media(&mut m, &h).unwrap(),
        None
    );

    // A device of that account that has the bytes uploads them (the server
    // says "upload", not "present"); then the account reads its blobs.
    let mut m2 = store();
    m2.apply_import(
        &import::prepare_path(fixture()).unwrap(),
        &ImportChoices::default(),
    )
    .unwrap();
    let r = sync_media(&mut m2, &ts, &mallory, MediaDownload::None);
    assert_eq!((r.uploaded, r.already_on_server), (local.len(), 0), "{r:?}");
    let r = sync_media(&mut m, &ts, &mallory, MediaDownload::All);
    assert_eq!(r.downloaded, local.len(), "{r:?}");
    assert_eq!(blobs(&m), local);
    // Alice's access is unchanged.
    assert!(urls(&tok).iter().all(Option::is_some));
}

/// POSTs JSON to the API; returns the status and the JSON body.
fn api(ts: &TestServer, token: &str, path: &str, body: Value) -> (u16, Value) {
    let r = ts
        .http
        .post(format!("{}{path}", ts.url))
        .bearer_auth(token)
        .json(&body)
        .send()
        .unwrap();
    let status = r.status().as_u16();
    let text = r.text().unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

#[test]
fn entry_points_keep_accounts_apart() {
    let ts = TestServer::start();
    let (alice, bob) = (ts.token("alice"), ts.token("bob"));
    let (st, r) = api(
        &ts,
        &alice,
        "/v1/api/tools/create_deck",
        json!({"id": "me/alice", "title": "Alice", "idempotency_key": "same-key"}),
    );
    assert_eq!(st, 200, "{r}");
    let note = json!({"id": "q", "type": "prompt_response", "prompt": "Q", "answer": "A"});
    let (st, r) = api(
        &ts,
        &alice,
        "/v1/api/tools/create_note",
        json!({"deck": "me/alice", "note": note, "idempotency_key": "note-1"}),
    );
    assert_eq!(st, 200, "{r}");

    // Idempotency keys belong to one account: bob's call with alice's key
    // runs, and does not get alice's result.
    let (st, r) = api(
        &ts,
        &bob,
        "/v1/api/tools/create_deck",
        json!({"id": "me/bob", "title": "Bob", "idempotency_key": "same-key"}),
    );
    assert_eq!(st, 200, "{r}");
    assert!(r.get("replayed").is_none(), "{r}");
    assert_eq!(r["result"]["deck"]["id"], "me/bob");
    let decks = |tok: &str| -> Vec<String> {
        let (_, v) = api(&ts, tok, "/v1/api/tools/list_decks", json!({}));
        v.as_array()
            .unwrap()
            .iter()
            .map(|d| d["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(decks(&alice), vec!["me/alice"]);
    assert_eq!(decks(&bob), vec!["me/bob"]);
    // Bob cannot read alice's records.
    let (st, _) = api(
        &ts,
        &bob,
        "/v1/api/tools/get_note",
        json!({"key": "me/alice:q"}),
    );
    assert_eq!(st, 404);
    let (st, _) = api(
        &ts,
        &bob,
        "/v1/api/tools/get_deck",
        json!({"deck": "me/alice"}),
    );
    assert_eq!(st, 404);

    // A confirmation token belongs to one account: bob cannot use (or use
    // up) alice's.
    let args = json!({"card": "me/alice:q:", "idempotency_key": "hist-1"});
    let (st, dry) = api(
        &ts,
        &alice,
        "/v1/api/tools/delete_review_history",
        args.clone(),
    );
    assert_eq!(st, 200, "{dry}");
    let token = dry["confirm_token"].as_str().unwrap().to_string();
    let mut real = args.clone();
    real["confirm"] = json!(token);
    let (st, e) = api(
        &ts,
        &bob,
        "/v1/api/tools/delete_review_history",
        real.clone(),
    );
    assert_eq!(st, 422, "{e}");
    let (st, r) = api(&ts, &alice, "/v1/api/tools/delete_review_history", real);
    assert_eq!(st, 200, "{r}");
    assert!(r.get("dry_run").is_none(), "{r}");

    // The undo log belongs to one account: bob's undo reverts bob's change.
    let (st, u) = api(
        &ts,
        &bob,
        "/v1/api/tools/undo",
        json!({"idempotency_key": "undo-1"}),
    );
    assert_eq!(st, 200, "{u}");
    assert!(decks(&bob).is_empty());
    let (st, _) = api(
        &ts,
        &bob,
        "/v1/api/tools/undo",
        json!({"idempotency_key": "undo-2"}),
    );
    assert_eq!(st, 422);
    assert_eq!(decks(&alice), vec!["me/alice"]);
    let (st, n) = api(
        &ts,
        &alice,
        "/v1/api/tools/get_note",
        json!({"key": "me/alice:q"}),
    );
    assert_eq!(st, 200, "{n}");

    // MCP: the same account rules, and DNS rebinding protection.
    let url = ts.url.clone();
    ts.rt.block_on(async {
        let c = mcp(&url, &bob).await;
        let (err, v, _) = call(&c, "list_decks", json!({})).await;
        assert!(!err && v.as_array().unwrap().is_empty(), "{v}");
        let (err, v, _) = call(&c, "get_note", json!({"key": "me/alice:q"})).await;
        assert!(err, "{v}");
        assert_eq!(v["kind"], "not_found", "{v}");
        c.cancel().await.ok();
    });
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    let post_mcp = |host: Option<&str>| {
        let mut r = ts
            .http
            .post(format!("{}/mcp", ts.url))
            .bearer_auth(&alice)
            .header("accept", "application/json, text/event-stream")
            .json(&init);
        if let Some(h) = host {
            r = r.header("host", h);
        }
        r.send().unwrap().status().as_u16()
    };
    assert_eq!(post_mcp(None), 200);
    assert_eq!(post_mcp(Some("evil.example")), 403);
    // An expired token on MCP: 401 naming the MCP resource metadata.
    let expired = ts.token_json(json!({"sub": "alice", "ttl_s": -120}));
    let r = ts
        .http
        .post(format!("{}/mcp", ts.url))
        .bearer_auth(&expired)
        .json(&init)
        .send()
        .unwrap();
    assert_eq!(r.status(), 401);
    let www = r.headers()["www-authenticate"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        www.contains("/.well-known/oauth-protected-resource/mcp") && www.contains("invalid_token"),
        "{www}"
    );
}

/// Idempotency results are kept for 7 days; maintenance deletes older
/// rows, in batches, and leaves newer ones and claims in progress.
#[test]
fn maintenance_deletes_old_idempotency_rows() {
    const DAY: i64 = 24 * 3600 * 1000;
    let ts = TestServer::start();
    let now = now_ms();
    // More old rows than one delete batch takes.
    ts.psql(&format!(
        "INSERT INTO idempotency (account_id, key, tool, result, created_at)
         SELECT 'old', 'k' || i, 'create_note', '{{}}', {} FROM generate_series(1, 2500) i",
        now - 8 * DAY
    ));
    ts.psql(&format!(
        "INSERT INTO idempotency (account_id, key, tool, result, created_at) VALUES
           ('new', 'done', 'create_note', '{{}}', {}),
           ('new', 'claim', 'create_note', '', {})",
        now - 6 * DAY,
        now - 60_000
    ));
    maintenance_at(&ts, now);
    assert_eq!(
        ts.psql("SELECT string_agg(account_id || '/' || key, ',' ORDER BY key) FROM idempotency"),
        "new/claim,new/done"
    );
}

#[test]
fn referenced_media_survives_gc_and_snapshots_count_as_references() {
    const DAY: i64 = 24 * 3600 * 1000;
    let ts = TestServer::start();
    let tok = ts.token("alice");
    let mut a = store();
    a.apply_import(
        &import::prepare_path(fixture()).unwrap(),
        &ImportChoices::default(),
    )
    .unwrap();
    sync(&mut a, &ts, &tok);
    sync_media(&mut a, &ts, &tok, MediaDownload::None);
    let local = blobs(&a);
    let image = hex(&sha256(
        &std::fs::read(fixture().join("assets/images/jikosyoukai_man.webp")).unwrap(),
    ));
    assert!(local.contains_key(&image));
    let refs = |sha: &str| {
        ts.psql(&format!(
            "SELECT ref_count FROM media_blobs WHERE sha256 = '\\x{sha}'"
        ))
    };
    let stored = |sha: &str| {
        ts.rt
            .block_on(ts.state.objects().exists_async(&format!("blobs/{sha}")))
            .unwrap()
    };
    let readable = |sha: &str| {
        let c = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        c.get(format!("{}/v1/media/{sha}", ts.url))
            .bearer_auth(&tok)
            .send()
            .unwrap()
            .status()
            .as_u16()
            == 302
    };
    // One note names the image.
    assert_eq!(refs(&image), "1");

    // Blobs that notes reference are never collected.
    maintenance_at(&ts, now_ms() + 31 * DAY);
    for sha in local.keys() {
        assert!(stored(sha), "referenced blob {sha} was deleted");
    }

    // A snapshot names the image too: one more reference.
    let snap = inza_sync::device::Transport::snapshot_info(&mut ts.transport(&tok)).unwrap();
    assert_eq!(refs(&image), "2");
    // The note stops naming the image. The snapshot still does, so the blob
    // stays, and the account can still read it (a device that installs the
    // snapshot needs it).
    let (st, r) = api(
        &ts,
        &tok,
        "/v1/api/tools/edit_note",
        json!({"key": "example/kaishi:kaishi-0002-私", "set": {"answer": "I (polite, general)"}, "idempotency_key": "drop-image"}),
    );
    assert_eq!(st, 200, "{r}");
    assert_eq!(refs(&image), "1");
    maintenance_at(&ts, now_ms() + 31 * DAY);
    assert!(
        stored(&image),
        "a blob that a retained snapshot names was deleted"
    );
    assert!(readable(&image));

    // When the snapshot is replaced and pruned, the reference goes; the
    // blob is deleted 30 days later, not before. (Replacement needs 1000
    // new events; `http.rs` tests it. Here the row is marked replaced.)
    ts.psql(&format!(
        "UPDATE snapshots SET replaced_at = {} WHERE hash = '\\x{}'",
        now_ms() - 2 * DAY,
        hex(&snap.hash)
    ));
    maintenance_at(&ts, now_ms());
    assert_eq!(ts.psql("SELECT count(*) FROM snapshots"), "0");
    assert_eq!(refs(&image), "0");
    maintenance_at(&ts, now_ms() + 29 * DAY);
    assert!(stored(&image), "deleted before 30 days");
    maintenance_at(&ts, now_ms() + 31 * DAY);
    assert!(!stored(&image));
    assert!(!readable(&image));
    // The other blobs are still referenced and stay.
    for sha in local.keys().filter(|s| **s != image) {
        assert!(stored(sha), "{sha}");
        assert!(readable(sha), "{sha}");
    }
}

#[test]
fn mcp_imports_a_package_with_media_as_large_as_the_api_takes() {
    use base64::Engine;
    let ts = TestServer::start();
    let tok = ts.token("alice");
    // 6 MiB of audio: about 8 MiB as base64 in a JSON-RPC body.
    let audio: Vec<u8> = (0..6 * 1024 * 1024u32)
        .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
        .collect();
    let files = json!({
        "deck.yaml": "format: open-deck\nid: me/big\ntitle: Big\n",
        "notes/a.yaml": "notes:\n  - id: talk\n    type: prompt_response\n    prompt:\n      - html: Listen\n        media:\n          - {kind: audio, src: assets/audio/long.mp3}\n    answer: A\n",
        "assets/audio/long.mp3": {"base64": base64::engine::general_purpose::STANDARD.encode(&audio)},
    });
    let url = ts.url.clone();
    ts.rt.block_on(async {
        let c = mcp(&url, &tok).await;
        let (err, r, text) = call(
            &c,
            "import_package",
            json!({"files": files, "idempotency_key": "big-1"}),
        )
        .await;
        assert!(!err, "{r} {text}");
        c.cancel().await.ok();
    });
    // The blob is stored and the account can read it.
    let sha = hex(&sha256(&audio));
    let mut b = store();
    sync(&mut b, &ts, &tok);
    assert_eq!(b.missing_media().unwrap(), vec![sha.clone()]);
    let got = transport(&ts, &tok)
        .fetch_media(&mut b, &sha)
        .unwrap()
        .expect("downloadable");
    assert!(got == audio);
}

#[test]
fn deleting_review_history_deletes_only_what_the_dry_run_listed() {
    let ts = TestServer::start();
    let tok = ts.token("alice");
    let mut a = store();
    a.apply_import(
        &import::prepare_path(fixture()).unwrap(),
        &ImportChoices::default(),
    )
    .unwrap();
    a.answer(
        "example/kaishi:oxygen:",
        inza_core::sched::Grade::Good,
        1500,
        &Default::default(),
    )
    .unwrap();
    sync(&mut a, &ts, &tok);
    let args = json!({"deck": DECK, "idempotency_key": "hist-deck"});
    let (st, dry) = api(
        &ts,
        &tok,
        "/v1/api/tools/delete_review_history",
        args.clone(),
    );
    assert_eq!(st, 200, "{dry}");
    assert_eq!(dry["reviews"], 1, "{dry}");
    // Another card of the deck gets a review after the dry run.
    a.answer(
        "example/kaishi:wa-topic:c1",
        inza_core::sched::Grade::Good,
        1500,
        &Default::default(),
    )
    .unwrap();
    sync(&mut a, &ts, &tok);
    // The confirmation was for one review: it does not delete the new one.
    let mut real = args.clone();
    real["confirm"] = dry["confirm_token"].clone();
    let (st, e) = api(&ts, &tok, "/v1/api/tools/delete_review_history", real);
    assert_eq!(st, 422, "{e}");
    sync(&mut a, &ts, &tok);
    assert_eq!(
        a.card_history("example/kaishi:wa-topic:c1").unwrap().len(),
        1
    );
    assert_eq!(a.card_history("example/kaishi:oxygen:").unwrap().len(), 1);
    // A new dry run lists both; its token deletes both.
    let (_, dry) = api(
        &ts,
        &tok,
        "/v1/api/tools/delete_review_history",
        args.clone(),
    );
    assert_eq!(dry["reviews"], 2, "{dry}");
    let mut real = args;
    real["confirm"] = dry["confirm_token"].clone();
    let (st, r) = api(&ts, &tok, "/v1/api/tools/delete_review_history", real);
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["result"]["deleted_reviews"], 2, "{r}");
    sync(&mut a, &ts, &tok);
    assert!(
        a.card_history("example/kaishi:wa-topic:c1")
            .unwrap()
            .is_empty()
    );
}

/// Before, errors from outside the API handlers were plain text or empty:
/// a missing token (401), an unknown route (404), a wrong method (405), a
/// body over the limit (413). The API documents JSON errors.
#[test]
fn api_errors_are_json_also_outside_the_handlers() {
    let ts = TestServer::start();
    let tok = ts.token("errors");
    let check = |r: reqwest::blocking::Response, status: u16, kind: &str| {
        assert_eq!(r.status().as_u16(), status);
        let www = r.headers().get("www-authenticate").cloned();
        let ct = r.headers()["content-type"].to_str().unwrap().to_string();
        assert!(ct.starts_with("application/json"), "{ct}");
        let v: Value = r.json().unwrap();
        assert_eq!(v["kind"], kind, "{v}");
        assert!(!v["message"].as_str().unwrap().is_empty(), "{v}");
        www
    };
    let url = |p: &str| format!("{}{p}", ts.url);
    let www = check(
        ts.http.get(url("/v1/api/me")).send().unwrap(),
        401,
        "unauthorized",
    );
    assert!(www.is_some(), "WWW-Authenticate kept");
    check(
        ts.http
            .get(url("/v1/api/me"))
            .bearer_auth("not-a-jwt")
            .send()
            .unwrap(),
        401,
        "unauthorized",
    );
    check(
        ts.http
            .get(url("/v1/api/nothing/here"))
            .bearer_auth(&tok)
            .send()
            .unwrap(),
        404,
        "not_found",
    );
    check(
        ts.http
            .delete(url("/v1/api/tools/list_decks"))
            .bearer_auth(&tok)
            .send()
            .unwrap(),
        405,
        "method_not_allowed",
    );
    check(
        ts.http
            .post(url("/v1/api/tools/list_decks"))
            .bearer_auth(&tok)
            .body(vec![b' '; inza_server::api::MAX_BODY_BYTES + 1])
            .send()
            .unwrap(),
        413,
        "too_large",
    );
    // Errors of the handlers keep their own JSON: a body that is not JSON,
    // an unknown tool, an operation that the API does not offer.
    check(
        ts.http
            .post(url("/v1/api/tools/list_decks"))
            .bearer_auth(&tok)
            .header("content-type", "application/json")
            .body("{")
            .send()
            .unwrap(),
        422,
        "invalid",
    );
    for p in ["/v1/api/tools/no_such_tool", "/v1/api/ops/missing_media"] {
        check(
            ts.http
                .post(url(p))
                .bearer_auth(&tok)
                .json(&json!({}))
                .send()
                .unwrap(),
            422,
            "invalid",
        );
    }
}

/// Before, a change that the core cannot undo (an import, a review history
/// deletion) left no undo log entry, and `undo` skipped it: it took back
/// an older change instead. Every MCP change is now in the log, and `undo`
/// stops at the import.
#[test]
fn every_mcp_change_is_in_the_undo_log() {
    let ts = TestServer::start();
    let tok = ts.token("undo-all");
    let url = ts.url.clone();
    ts.rt.block_on(async {
        let client = mcp(&url, &tok).await;
        let (err, r, _) = call(&client, "create_deck", json!({"id": "me/first", "title": "First", "idempotency_key": "d-1"})).await;
        assert!(!err, "{r}");
        let files = json!({"deck.yaml": "format: open-deck\nid: me/chem\ntitle: Chemistry\n",
                           "notes/a.yaml": "notes:\n  - {id: oxygen, type: prompt_response, prompt: Symbol for oxygen?, answer: O}\n"});
        let (err, r, _) = call(&client, "import_package", json!({"files": files, "idempotency_key": "imp-1"})).await;
        assert!(!err, "{r}");
        assert!(r["changes"]["undo_id"].is_i64(), "{r}");

        let (err, e, _) = call(&client, "undo", json!({"idempotency_key": "u-1"})).await;
        assert!(err, "{e}");
        assert!(e["message"].as_str().unwrap().contains("import_package"), "{e}");
        let (_, decks, _) = call(&client, "list_decks", json!({})).await;
        assert_eq!(decks.as_array().unwrap().len(), 2, "undo took back the deck: {decks}");

        // A later change undoes; then undo stops at the import again.
        let note = json!({"id": "neon", "type": "prompt_response", "prompt": "Symbol for neon?", "answer": "Ne"});
        let (err, r, _) = call(&client, "create_note", json!({"deck": "me/chem", "note": note, "idempotency_key": "n-1"})).await;
        assert!(!err, "{r}");
        let (err, u, _) = call(&client, "undo", json!({"idempotency_key": "u-2"})).await;
        assert!(!err, "{u}");
        assert_eq!(u["tool"], "create_note", "{u}");
        let (err, _, _) = call(&client, "undo", json!({"idempotency_key": "u-3"})).await;
        assert!(err);
        client.cancel().await.ok();
    });
    assert_eq!(
        ts.psql("SELECT string_agg(tool || ':' || (ops IS NOT NULL)::text, ',' ORDER BY id) FROM undo_log WHERE account_id = 'undo-all'"),
        "create_deck:true,import_package:false,create_note:true"
    );
}
