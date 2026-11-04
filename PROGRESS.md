# Progress

The state of the code against the design documents. Update this file when an
item is done or found. It is not a log: remove items that are done.

## State

- All 7 components (core, server, CLI, web, desktop, iOS, Android) exist and
  pass their own suites. Rounds 1–8 of 10 review passes are merged into
  local `main`. Rounds 9 (slop, UX, fidelity to the docs and the design
  system) and 10 (final hostile audit) remain.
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

- `own_undo_label` slows as a connection writes: the connection's own undo
  rows are never pruned (61 µs → 202 µs after 3000 writes). Prune below the
  `core_undo` limit.
- No stepped version of the main sync. On web, a snapshot, repair or new
  device ID still blocks the worker for up to 30 s per request.
- Cold study index load: about 47 ms at 30k notes on a laptop, about 1 s on
  the Android emulator. Faster needs a schema decision (a narrow queue
  table).
- `StudySession.load` builds the queue twice (no single call for counts plus
  the next entry outside an answer).
- `inza status` takes 335 ms in `media_status` (`missing_media` reads every
  record).
- No streaming `add_asset`: `note add`/`edit` load media fully, up to 100 MiB.
- In-memory `export_zip` peaks at about 2.8× the deck size. Clients use the
  streamed export; the in-memory one remains for wasm.
- Web per-tab undo cannot see writes with no undo entry (for example an
  import) from another tab.
- `Store::undo` (the CLI's `inza undo`) skips a change without an undo
  record: after `note add`, then `deck import` or `card delete-history`,
  `inza undo` takes back the `note add`. The server's undo log stops at
  such a change (migration 0009); the core's `core_undo` needs the same
  stop entry.
- The import preview cannot show what each side changed from the base
  (DECK_DESIGN §11 Learner edits): `FieldConflict` (import.rs:234) has
  the learner and package values only, no base value.
- The sync issues list cannot show the lost value of a rejected change
  (SYNC §9.5): the `issues` rejected entries have the reason only.
- No reviews per day or streak for the design system's ReviewHeatmap
  (B.9): no client shows it.
- `edit_deck`, `delete_deck_bodies`, `archive_deck`, and `restore_deck`
  (ops.rs:381, 410, 510, 525) return `not_found(id)` without `deck `, so
  the message is `not found: me/x` and the CLI cannot add its hint.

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

## Open: clients

- Desktop: the Windows sleep detection was never compiled (no Windows
  target). Media that arrives for the card on screen is read on the main
  thread.
- iOS: a real suspension cannot be tested on the simulator. Performance
  baselines exist only for one Mac and simulator.
- Android: `LiveTest` and the tablet AVD were not run in the last rounds.
- Web: tags are a text field; DECK_DESIGN §11 names tag pickers (the core
  has `tags`). The import preview does not show deck field changes
  (`deck_fields`) or a package change kept back because the merged note
  broke a format rule (`merge_invalid`). A route change does not move
  focus to the new page, so a screen reader does not announce it.
- Not run on `main` after the last merges: the full Playwright, iOS and
  Android suites (they passed in each branch).

## Not verified

- SYNC_DESIGN §15 (Railway failover, conditional PUT, recovery window).
- SYNC_DESIGN §14: the 24-hour simulation run.
