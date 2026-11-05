# Inza web

TanStack Start in SPA mode, React, TypeScript. The Rust core runs as WASM in
a dedicated worker with the account database (SQLite) in OPFS. Styles are the
design system's own `design-system/tokens.css` and `components.css`, imported
as they are; `src/styles.css` only adds app layout.

## Layout

| Path | What |
|---|---|
| `src/core/core.worker.ts` | The worker: `InzaStore.openOpfs` and every core operation. Media runs in steps (`mediaSync`, `mediaFetch`): each step's requests go out with `fetch` (30 s to the server, 120 s to the object store), and the worker answers other operations while they wait. After a media route answers 429, no media request goes out until its `Retry-After` is over (else a minute). The core's own sync (a snapshot, a repair, a new device ID) runs in steps the same way (`syncJob`, SYNC §8.5), one request at a time. Absolute `http(s)://` paths are presigned media URLs: sent unchanged, without `Authorization`, `PUT` bodies without `Content-Type`. Imports read the picked files here, after a size check with the core's `maxFileBytes` and `maxPackageBytes`. |
| `src/core/client.ts` | One tab per origin holds the database (Web Lock `inza-db`); other tabs send operations to it over the `inza` BroadcastChannel (SYNC §9.4). A write whose holder closed before it answered fails with a message and is never sent again. A worker script that does not load is started again. A tab undoes only its own changes: the holder knows which tab made the newest ones (tabs share one core connection, so the core's `undo_own` cannot tell them apart). |
| `src/core/sync.ts` | When sync runs (SYNC §8.7, §8.8, §9.7): start, foreground, network back, 2 s after a change, every 5 min without a live socket, backoff with jitter or `Retry-After`. One sync is a run of rounds: the core makes each request, it goes as a message on the WebSocket `/v1/sync/live` while that is open (a few rounds), else as `POST /v1/sync` with `fetch` from the tab (30 s timeout), and the core applies the answer; a slow server does not hold the database. Only a snapshot, repair or new device ID runs the core's own sync, in steps in the worker. After a sync: media (`none` on cellular or Save-Data), then the live socket. Waits use the monotonic clock. |
| `src/sw.js` | The service worker: precaches the build (fonts on first use), so the app opens and changes screens offline. The build writes it to `dist/client/sw.js`. |
| `src/core/auth.ts` | Sign-in as the desktop app and the CLI do it: the server's protected resource metadata names the issuer. The server's dev issuer: a token for a typed name. Any other issuer (WorkOS AuthKit or any OIDC provider): authorization code with PKCE, back to `/auth/callback`; refresh tokens renew the session. |
| `src/core/storage.ts` | One OPFS database per account, persistent storage (SYNC §9.8), and the full-storage check. |
| `src/core/errors.ts` | `CoreCallError` and the text each failure shows; `src/components/Notice.tsx` shows an error that stops a page or an action, with the core's problems. |
| `src/core/perf.ts` | Worker call timings for `e2e/perf.spec.ts`, only with localStorage `inza.perf`. |
| `src/lib/media.ts` | Media for a card: local blob first, else `fetchMedia` (the core's `mediaFetch` steps: one presigned GET), shown when it arrives. |
| `src/components/CardView.tsx` | Draws the card tree (`crates/render/src/tree.rs`) as DOM. Math is the tree's sanitized MathML, drawn by the browser. |
| `src/routes/` | Decks, study, import, browse (rows load 200 at a time as the list scrolls), note editor, sync issues (`conflicts.tsx`), settings, deck options and export (`deck.$id.tsx`), stats. `⌘K` palette in `src/components/Palette.tsx`. |

## Run

```sh
bun install
bun run wasm          # builds crates/wasm/pkg (needs llvm-ar; see crates/wasm/build-pkg.sh), then wasm-opt -Oz from the binaryen dev dependency
bun run dev           # http://localhost:3000
bun run test          # unit tests (bun test)
bun run typecheck
```

## End-to-end tests

`e2e/` runs the built app in Chromium against the real server, Postgres and
MinIO (Playwright). Each browser context is a device with its own database;
two pages of one context are two tabs. Every test signs in with its own
account, so the database needs no reset.

```sh
docker compose up -d postgres minio                          # repo root
cargo build --release -p inza-server --features dev-issuer   # repo root
bunx playwright install chromium
bun run e2e           # builds the app, starts the server on :8090, runs e2e/
```

Ports and the server binary are variables; see `playwright.config.ts`.

| Spec | Covers |
|---|---|
| `fault.spec.ts` | The network drops after the server stored a push, a slow network, HTTP 429, 503 and 426, the live socket closes or goes half-open (both ways), the server restarts (the test starts its own server on `18320 +` worker index), uploads and downloads cut in transit or with wrong bytes, offline across a closed tab, a sync server, token renewal or media request that never answers, the tab closes while the server answers a sync, the clock jumps back during a backoff and while a card is shown. |
| `storage.spec.ts` | Six tabs at once, the tab that holds the database closes after it ran another tab's answer (it must count once), a new tab opens during another tab's write, the storage quota is full during an import and during a sync (CDP `Storage.overrideQuotaForOrigin`), an old tab holds the database files, the worker script or the wasm does not load, OPFS is refused, the tab closes or reloads during an import. `slowCore` (e2e/helpers.ts) holds a tab's worker answers and lists the operations it ran. |
| `stress.spec.ts` | 30 decks; heavy cards (big and deep HTML and MathML, odd Unicode). Numbers print as `[numbers]` lines. |
| `perf.spec.ts` | Performance numbers (project `perf`, after `stress`): first load, import, browse scrolling and search, time to the first card, reveal and answer latency, long tasks, worker traffic, React commits, memory over 200 answers, OPFS size and writes, with 20 000 notes. Writes `perf-results/*.json`; variables in the file. The app records worker calls only with localStorage `inza.perf` set. |
| `fuzz.spec.ts` | Broken packages through the ZIP picker (`FUZZ_SEED`, `FUZZ_CASES`); a note over the 512 KiB event limit. |

Stress and fuzz are the project `stress`; it runs after the others. `--project e2e` skips it; `--project stress --no-deps` runs it alone.

The dev server proxies `/v1`, `/.well-known` and `/dev-issuer` to
`INZA_SERVER` (default `http://localhost:8080`). The app works without a
server. Sync starts after **Settings → Sign in**. With a server that runs the
dev issuer (`DEV_ISSUER=1`, binary built with `--features dev-issuer`;
`docker compose up` at the repo root does this), any name signs in.

## Build and serve from the Rust server

```sh
bun run build         # static files in apps/web/dist/client (index.html is the SPA shell)
```

The Rust server serves the web app's static files (ABOUT.md, Deployment). A
server you run yourself serves the directory that `WEB_DIR` names:

```sh
WEB_DIR=$PWD/apps/web/dist/client inza-server
```

The server image (the root `Dockerfile`, which Railway builds, and `docker
compose up --build`) builds the core as WASM and this app itself, and serves
it from `/web` (`WEB_DIR=/web`); nothing needs to be mounted.

The server falls back to `index.html` for unknown paths, so client routes such
as `/study` load directly.

## Media bucket CORS

The browser talks to the media bucket directly with presigned URLs, so the
bucket must allow `GET` and `PUT` from the app origin. Example for S3
(`aws s3api put-bucket-cors --bucket <bucket> --cors-configuration file://cors.json`):

```json
{"CORSRules": [{
  "AllowedOrigins": ["https://app.example.com"],
  "AllowedMethods": ["GET", "PUT"],
  "AllowedHeaders": ["*"],
  "ExposeHeaders": ["ETag"],
  "MaxAgeSeconds": 3600
}]}
```

`ETag` must be exposed for multipart uploads. MinIO (the local compose setup)
answers CORS for all origins by default; restrict it with
`MINIO_API_CORS_ALLOW_ORIGIN=http://localhost:3000,http://localhost:8080`.

## Configuration (build time)

| Variable | Default | Use |
|---|---|---|
| `VITE_INZA_SERVER` | same origin | Sync server origin. |
| `VITE_INZA_CLIENT_ID` | | The OAuth client ID registered with the issuer, with the redirect URI `<app origin>/auth/callback`. Not needed for the dev issuer. |
