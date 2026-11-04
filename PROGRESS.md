# Progress

The state of the code against the design documents. Update this file when an
item is done or found. It is not a log: remove items that are done.

## State

- All 7 components (core, server, CLI, web, desktop, iOS, Android) exist and
  pass their own suites. Rounds 1–9 of 10 review passes are merged into
  local `main`, and round 10 (final hostile audit) for the server and the
  CLI. The web's round 10 is on branch `p10-web`.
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

- No stepped version of the main sync. On web, a snapshot, repair or new
  device ID still blocks the worker for up to 30 s per request.
- Cold study index load: about 47 ms at 30k notes on a laptop, about 1 s on
  the Android emulator. Faster needs a schema decision (a narrow queue
  table).
- `add_asset` streams audio and video; an image file is still held whole
  while its header is read (as in an import scan).
- Import: a note that comes back with its deck (or by `restore_deleted`)
  takes the package content whole; only `personal` is kept. DECK §11 wants
  the per-field merge with the tombstone's base.
- Import: deck title, description, language, and license changed by both
  the learner and the package keep the learner value with no conflict in
  the preview (ABOUT: show the conflict).
- Import: cards of notes the learner created keep their old position when
  a new package renumbers the package cards, so they can come before them.
- SYNC §9.5: the sync issues list shows no lost value: the `issues` op
  leaves out the event (`Device::issues` has it, unused).
- SYNC §5.3: a batch is filled to 1 MiB without regard to groups, so a
  group that fits one batch can be split.
- `sched::bury_manually`/`unbury` are used only by sched tests; the core
  writes the same rule itself.
- In-memory `export_zip` peaks at about 2.8× the deck size. Clients use the
  streamed export; the in-memory one remains for wasm.
- The import preview cannot show what each side changed from the base
  (DECK_DESIGN §11 Learner edits): `FieldConflict` (import.rs:234) has
  the learner and package values only, no base value.
- No reviews per day or streak for the design system's ReviewHeatmap
  (B.9): no client shows it.
- Web undo calls the WASM `undo` (the newest change of the profile) behind
  a per-tab check in TypeScript. An import or a history delete now stops
  undo, but a sync of another device's change does not block it there
  (ABOUT: undo is refused after a sync); native apps use `undo_own`.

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
  51 notes, 103 rejected events); the sync issues list names no deck or
  note.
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

- CLI: a table's grid can have millions of columns (`colspan` up to 1000
  per cell: a 500 KB note has 20 million grid places). The CLI painter
  prints only the columns where a cell starts, and the web painter keeps
  only the columns where a cell starts or ends above 1000 columns (12 000
  cells of colspan 1000: 21.5 s to show, now 0.3 s). The desktop, iOS,
  and Android painters were not checked with such a table.
- CLI: when the issuer rotates the refresh token and `config.json` cannot
  be written then (a full disk), the new token is lost and the next sync
  needs `inza login`.

- Desktop: the Windows sleep detection was never compiled (no Windows
  target). Media that arrives for the card on screen is read on the main
  thread.
- Desktop (pass 9, not done): the note editor has no Color tool and
  Browse has no deck select, as web has. Tab reaches the screen's controls
  before the top bar (GPUI orders tab stops by paint order).
- iOS: a real suspension cannot be tested on the simulator. Performance
  baselines exist only for one Mac and simulator.
- iOS: no widget and no Dynamic Island (Live Activity) yet, though ABOUT
  names them; the app has no WidgetKit or ActivityKit target.
- Android: `LiveTest` and the tablet AVD were not run in the last rounds
  (pass 9 ran `TabletTest` on the phone at 1600×2560, 280 dpi).
- Android: no home screen widget, though ABOUT names widgets; the app has
  no `AppWidgetProvider` or Glance target. Tags are a text field, as on web.
- Web: tags are a text field; DECK_DESIGN §11 names tag pickers (the core
  has `tags`). The import preview does not show deck field changes
  (`deck_fields`) or a package change kept back because the merged note
  broke a format rule (`merge_invalid`). A route change does not move
  focus to the new page, so a screen reader does not announce it.
- Web: the session (with the refresh token) is in `localStorage`, which
  any script of the origin can read; the Content Security Policy is the
  guard. The issuer metadata's `issuer` is not compared with the
  expected issuer (RFC 8414 §3.3).
- Web: a ZIP near the 1 GiB package limit is read whole in the worker and
  copied into the wasm memory; not tried (the tab may run out of memory).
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
