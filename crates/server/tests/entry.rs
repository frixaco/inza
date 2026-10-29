//! The API and MCP entry points end to end, against Postgres 17 and MinIO in
//! Docker: two devices (inza-core stores, as in the CLI) import and sync the
//! DECK_DESIGN §13 example; an rmcp client lists tools, reads due cards,
//! creates a note twice with one idempotency key, gets validator errors,
//! reads the format rules, undoes, and deletes review history with a
//! confirmation token; the devices see every change after a sync.

mod common;

use std::path::Path;

use common::*;
use inza_core::http::{HttpClient, HttpRequest, HttpResponse, HttpTransport};
use inza_core::sync::device::SystemEnv;
use inza_core::{ImportChoices, Store, import};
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
        let url = format!("{}{}", self.base, req.path);
        let mut b = if req.method == "GET" { self.http.get(url) } else { self.http.post(url).body(req.body) };
        b = b.bearer_auth(&self.token);
        if let Some(ct) = req.content_type {
            b = b.header("content-type", ct);
        }
        if let Some(r) = req.range {
            b = b.header("range", r);
        }
        let r = b.send().map_err(|e| e.to_string())?;
        let status = r.status().as_u16();
        let content_type = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        Ok(HttpResponse { status, content_type, body: r.bytes().map_err(|e| e.to_string())?.to_vec(), retry_after_ms: None })
    }
}

fn store() -> Store {
    Store::open_in_memory(Box::new(SystemEnv::default())).unwrap()
}

fn sync(s: &mut Store, ts: &TestServer, token: &str) {
    let mut t = HttpTransport::new(Http { base: ts.url.clone(), token: token.into(), http: ts.http.clone() });
    let r = s.sync(&mut t).expect("sync");
    assert!(r.done, "{r:?}");
    assert_eq!(r.repairs, 0, "a digest repair is a bug");
}

type Client = RunningService<RoleClient, ()>;

async fn mcp(ts_url: &str, token: &str) -> Client {
    let cfg = StreamableHttpClientTransportConfig::with_uri(format!("{ts_url}/mcp")).auth_header(token.to_string());
    ().serve(StreamableHttpClientTransport::from_config(cfg)).await.expect("mcp client")
}

/// Calls a tool; returns `(is_error, structured content, text)`.
async fn call(c: &Client, name: &str, args: Value) -> (bool, Value, String) {
    let Value::Object(m) = args else { panic!("object") };
    let r = c.call_tool(CallToolRequestParams::new(name.to_string()).with_arguments(m)).await.expect("call_tool");
    let text = r.content.iter().filter_map(|b| b.as_text().map(|t| t.text.clone())).collect::<Vec<_>>().join("\n");
    // Arrays have no structured content (it must be an object): the text is
    // the same JSON.
    let v = r.structured_content.unwrap_or_else(|| serde_json::from_str(&text).unwrap_or(Value::Null));
    (r.is_error == Some(true), v, text)
}

/// Uploads every blob of a device (SYNC_DESIGN §10), as `inza sync` does.
fn upload_media(s: &Store, ts: &TestServer, token: &str) {
    use inza_sync::media::{CommitRequest, CommitResponse, CommitResult, MissingItem, MissingRequest, MissingResponse, UploadPlan};
    let mut st = s.device().connection().prepare("SELECT bytes FROM core_media").unwrap();
    let blobs: Vec<Vec<u8>> = st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    let req = MissingRequest { items: blobs.iter().map(|b| (inza_sync::types::sha256(b), b.len() as u64)).collect() };
    let resp: MissingResponse = ts.call(token, "/v1/media/missing", &req).unwrap();
    let mut keys = Vec::new();
    for (h, item) in resp.items {
        if let MissingItem::Upload { staging_key, plan: UploadPlan::Single { url } } = item {
            let b = blobs.iter().find(|b| inza_sync::types::sha256(b) == h).unwrap();
            assert!(ts.http.put(url).body(b.clone()).send().unwrap().status().is_success());
            keys.push(staging_key);
        }
    }
    let r: CommitResponse = ts.call(token, "/v1/media/commit", &CommitRequest { staging_keys: keys }).unwrap();
    assert!(r.results.iter().all(|(_, c)| *c == CommitResult::Stored));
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
    a.apply_import(&prepared, &ImportChoices::default()).unwrap();
    sync(&mut a, &ts, &tok);
    upload_media(&a, &ts, &tok);
    let mut b = store();
    sync(&mut b, &ts, &tok);
    assert_eq!(b.deck_notes(DECK, false).unwrap().len(), 6);

    // MCP without a token: 401 with the protected resource metadata URL.
    let r = ts.http.post(format!("{}/mcp", ts.url)).header("content-type", "application/json").body("{}").send().unwrap();
    assert_eq!(r.status().as_u16(), 401);
    let wa = r.headers().get("www-authenticate").unwrap().to_str().unwrap().to_string();
    assert!(wa.contains(&format!("resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"", ts.url)), "{wa}");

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
    assert_eq!(b.note(&key).unwrap().status, inza_core::RecordStatus::Deleted);

    // A review on device A; MCP sees the history, and deleting it needs a
    // confirmation token from a dry run.
    let card = "example/kaishi:oxygen:";
    a.answer(card, inza_core::sched::Grade::Good, 1500, &Default::default()).unwrap();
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
        let (err, _, _) = call(&client, "delete_review_history", json!({"note": "example/kaishi:oxygen", "confirm": token, "idempotency_key": "hist-2"})).await;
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
        let mut r = ts.http.post(format!("{}{path}", ts.url)).bearer_auth(&tok).json(&body);
        if let Some(k) = key {
            r = r.header("idempotency-key", k);
        }
        let r = r.send().unwrap();
        (r.status().as_u16(), r.json::<Value>().unwrap())
    };
    let (st, decks) = post("/v1/api/tools/list_decks", None, json!({}));
    assert_eq!(st, 200, "{decks}");
    assert_eq!(decks.as_array().unwrap().len(), 2);
    let (st, r1) = post("/v1/api/ops/create_deck", Some("api-deck-1"), json!({"id": "me/api", "title": "From the API"}));
    assert_eq!(st, 200, "{r1}");
    let (_, r2) = post("/v1/api/ops/create_deck", Some("api-deck-1"), json!({"id": "me/api", "title": "From the API"}));
    assert_eq!(r2["replayed"], true);
    let (st, e) = post("/v1/api/ops/create_deck", None, json!({"id": "me/api", "title": "again"}));
    assert_eq!(st, 422, "{e}");
    let (st, e) = post("/v1/api/tools/create_note", None, json!({"deck": "me/api", "note": "{}"}));
    assert_eq!(st, 422, "{e}");
    assert!(e["message"].as_str().unwrap().contains("idempotency_key"));
    sync(&mut b, &ts, &tok);
    assert_eq!(b.deck("me/api").unwrap().title, "From the API");

    // Another account sees none of it.
    let other = ts.token("mallory");
    let mut m = store();
    sync(&mut m, &ts, &other);
    assert!(m.decks().unwrap().is_empty());
}
