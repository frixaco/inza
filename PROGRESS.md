# Progress

The state of the code against the design documents. Update this file when an
item is done or found. It is not a log: remove items that are done.

## State

- All 7 components (core, server, CLI, web, desktop, iOS, Android) exist and
  pass their own suites. All 10 review passes are merged into local `main`,
  and every suite above passed on `main` after the last merge.
- Nothing from these passes is pushed to `origin`.

## How to check

| Component | Command |
|---|---|
| Rust workspace | `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace --exclude inza-server` |
| Server | `cargo test -p inza-server -- --test-threads=2` (needs Docker) |
| CLI benchmarks | `crates/cli/bench/bench.py` → `crates/cli/bench/RESULTS.md` |
| Web | in `apps/web`: `bun run wasm`, `bun run typecheck`, `bun run test`, `bun run e2e` (see its README) |
| Desktop | `cargo test -p inza-desktop`; `apps/desktop/scripts/test-server.sh` |
| iOS | `apps/ios/scripts/test-ios.sh` |
| Android | `./gradlew test` in `apps/android`; instrumented tests in `apps/android/faults/README.md` |

## Open: core

- Cold study index with the queue table (`core_queue`): 22 ms at 30 000
  notes on a laptop (41 ms before). On the iOS simulator at 20 000 notes,
  on a new connection: the first card with its counts (`study_next`)
  14 ms and the deck counts 14 ms with the release core, 60–77 ms with
  the dev core the tests use; the open itself is under 1 ms. On the
  Android phone emulator at 30 000 notes (StressTest, release core, the
  file in the page cache): `study_next` 21 ms and the deck counts
  (`summaries`) 24 ms, about 1 s before; the open 1 ms. The
  triggers cost an import of a new deck about 10% (1.55 → 1.71 s at
  30 000 notes), and an answer on web writes 9 pages instead of 8.

## Open: server

- No scope checks per entry point (system-design.html, Auth guard): the
  documents name no scopes. The 401 challenge and the resource metadata
  list `SCOPES_SUPPORTED`, but no route requires one. Needs a decision on
  the scope names.
- Silent push (SYNC_DESIGN §8.1) is not delivered: the server has only
  the logging `PushSender` (no APNs or FCM sender), and no client calls
  `POST /v1/push/register`.
- A 10k-note group writes 190k field rows in about 400 ms, mostly index work.
- Load test numbers (SYNC_DESIGN §14) were last taken in debug mode; the
  1000-socket run was not repeated.
- A presigned PUT does not bind the size: `ObjectStore::presign_put`
  (crates/sync/src/media.rs:52) has no size argument, so a device can
  store up to 5 GiB per staging key (and per multipart part) until the
  7-day staging cleanup. The commit reads at most the declared size + 1.
- DECK §5 sets no ID length. Postgres cannot index a key over about
  2.7 KB, so the server rejects an event that names a record or card ID
  over 1 KiB (`MAX_ID_BYTES`), a review too, against SYNC §9.5 ("a review
  is never rejected"). Needs a document decision: an ID length limit in
  DECK §5, checked by the deck validator and the core. Until then a valid
  package with one such note imports, and after the sync the whole deck
  is gone from the device (the server rejects the import group; web test:
  51 notes, 103 rejected events); on web and iOS, Sync issues lists the
  lost notes.
- The live socket takes the token in the URL (`?access_token=`, the only
  way a browser can send one): it reaches access logs, such as the
  platform's edge logs, and the server's own with `tower_http` at debug
  (`TraceLayer` logs the URI). Needs a server and web change, such as the
  token in the first message or in `Sec-WebSocket-Protocol`.
- The web app's files have no security headers. The app sets its Content
  Security Policy in a `meta` tag (apps/web/vite.config.ts), which cannot
  carry `frame-ancestors`, so another site can frame the app.
- `import_package` through the API or MCP takes a ZIP that unpacks to at
  most the large body budget (256 MiB by default); DECK §1 allows 1 GiB.
  The app and the CLI import locally and are not limited.

## Open: clients

- A table's grid can have millions of columns (`colspan` up to 1000 per
  cell). The core cuts spans at 1000 columns; the CLI prints only the
  columns where a cell starts; desktop, iOS and Android draw at most 2000
  cells per card face (iOS: 1500 spanned columns lay out in 0.26 s on the
  simulator; Android not timed on a device).
- iOS: a table wider than the card is cut at the card's edge; there is no
  horizontal scroll.
- CLI: when the issuer rotates the refresh token and `config.json` cannot
  be written then (a full disk), the new token is lost and the next sync
  needs `inza login`.

- Desktop: the Windows sleep detection was never compiled (no Windows
  target).
- Desktop: some store calls still run on the main thread: the editor's
  load and save, deck options, settings, the sync issues list, stats,
  and Browse's preview of the selected row. Each is one note or one deck
  (Browse ↓ with preview: 2.4 ms at 50 000 notes); not measured with
  another thread holding the connection.
- Desktop keeps the blocking `sync` (not `sync_job`): it runs on the sync
  thread with its own connection, so the UI does not wait. On that
  thread, an on-demand image of the card on screen waits for a running
  sync, mostly for its media part (the blobs due in 7 days, up to
  100 MiB each), which the stepped sync does not cover.
- Desktop: the tokens are in `desktop.json` (mode 0600, folder 0700), not
  in the OS keychain; no document names a keychain. As in the CLI, an
  `http://` server gets the token unencrypted.
- iOS: a real suspension cannot be tested on the simulator. Performance
  baselines exist only for one Mac and simulator; the cold study load
  test (`testColdStudyLoad`) has none yet.
- iOS test script: once in pass 11 the full-disk image (12 MB) stayed
  attached after a run, and the next run's `hdiutil create -ov` then
  hung until the image was detached by hand (`hdiutil detach -force`).
  The cause is not known.
- iOS: long lists show their first rows (import preview 50 per list,
  conflicts 50, archive 50 notes per deck, import problems 100). The
  archive has no Restore all: a note past the first 50 shows only after
  others are restored.
- iOS: no widget and no Dynamic Island (Live Activity), though ABOUT
  names them. On hold until the release (owner's decision).
- Android: no home screen widget, though ABOUT names widgets. On hold
  until the release (owner's decision).
- Android: tags are a text field, as on web.
- Web: tags are a text field; DECK_DESIGN §11 names tag pickers (the core
  has `tags`). The import preview does not show deck field changes
  (`deck_fields`) or a package change kept back because the merged note
  broke a format rule (`merge_invalid`). A route
  change does not move focus to the new page, so a screen reader does not
  announce it.
- Web: the session (with the refresh token) is in `localStorage`, which
  any script of the origin can read; the Content Security Policy is the
  guard. The issuer metadata's `issuer` is not compared with the
  expected issuer (RFC 8414 §3.3).
- Web: a ZIP near the 1 GiB package limit is read whole in the worker and
  copied into the wasm memory; not tried (the tab may run out of memory).
- The wasm `InzaStore.sync(request)` (blocking, for synchronous XHR) has
  no user: the web worker runs the stepped sync (`syncJob`). It can go
  from crates/wasm.
- ReviewHeatmap heat differs on desktop: web, the CLI, iOS and Android
  take the quartile of the learner's own days with reviews; desktop takes a
  quarter of the busiest day (apps/desktop/src/screens/stats.rs
  `heat_levels`), so a day with 2 reviews among days of 1, 2, 3, 5 and 9
  is level 2 on web and 1 on desktop.
- iOS keeps the blocking `sync` (not `sync_job`): it runs on the
  transfer connection's own queue, so no screen waits for it, and the
  core holds no transaction across a request. On that queue an
  on-demand image (`fetch_media`) and a live message wait for a running
  sync, mostly for its media part, which the stepped sync does not
  cover.
- Android: the live socket (OkHttp's WebSocket) reads an incoming
  message whole, with no size limit (OkHttp 4.12 refuses only a frame
  length over 2⁶³), so a hostile server can still fill the memory there;
  desktop caps it (`max_message_size`), and iOS's socket stops at 1 MiB
  by default. Needs another socket client or a reader that counts frames.
- Android keeps the blocking `sync` (not `sync_job`): it runs on the sync
  worker with its own connection, and an on-demand image (`fetch_media`)
  has a third connection, so neither a screen nor a card's media waits
  for a running sync; only a live push waits for the worker.
- Not run on `main` after the last merges: the iOS and Android suites and
  the web perf project (they passed in each branch).

## Decisions needed (document or code)

- DECK §11 "Burying only delays a card; it never changes its schedule":
  with "bury review siblings" on, load balancing avoids the siblings' due
  days, as Anki does, so the setting changes intervals.
- DECK §11 replay: on the back, `Card.autoplay` lists only the media that
  the reveal shows, and clients replay that list, so replay skips front
  audio still on screen.
- SYNC §9.2 says a device sends again the events after `device_high_seq`;
  it sends every retained event (safe; the server deduplicates). §13 lists
  `outbox.confirmed_at`; the code has `acked_epoch`/`in_confirmed`. §9.1
  lists fewer digest items than the code adds (status, schedule events,
  remaps, rejections).

## Not verified

- SYNC_DESIGN §15 (Railway failover, conditional PUT, recovery window).
- SYNC_DESIGN §14: the 24-hour simulation run.
