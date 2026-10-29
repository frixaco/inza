# Inza web

TanStack Start in SPA mode, React, TypeScript. The Rust core runs as WASM in
a dedicated worker with the account database (SQLite) in OPFS. Styles are the
design system's own `design-system/tokens.css` and `components.css`, imported
as they are; `src/styles.css` only adds app layout.

## Layout

| Path | What |
|---|---|
| `src/core/core.worker.ts` | The worker: `InzaStore.openOpfs`, every core operation, sync over synchronous XHR. Absolute `http(s)://` paths from the core are presigned media URLs: sent unchanged, without `Authorization`, `PUT` bodies without `Content-Type`. |
| `src/core/client.ts` | One writer tab per origin (Web Lock `inza-db`); other tabs send operations to it over the `inza` BroadcastChannel (SYNC §9.4). Sync scheduling: start, focus, online, 2 s after a change, every 5 min, backoff with jitter. `navigator.storage.persist()`. After each sync, `syncMedia` uploads pending media and downloads media of cards due soon (`none` on cellular or Save-Data). The WebSocket live channel (`/v1/sync/live`) applies pushes and replaces the 5-minute poll while open. |
| `src/lib/media.ts` | Media for a card: local blob first, else `fetchMedia` (one presigned GET), shown when it arrives. |
| `src/core/auth.ts` | Sign-in. `Sign in (dev)` mints a token from the server's dev issuer; `signInWorkOS()` is the AuthKit seam. One OPFS database per account. |
| `src/components/CardView.tsx` | Draws the card tree (`crates/render/src/tree.rs`) as DOM. Math is the tree's sanitized MathML, drawn by the browser. |
| `src/routes/` | Decks, study, import, browse, note editor, conflicts, settings, deck options and export (`deck.$id.tsx`), stats. `⌘K` palette in `src/components/Palette.tsx`. |

## Run

```sh
bun install
bun run wasm          # builds crates/wasm/pkg (needs llvm-ar; see crates/wasm/build-pkg.sh)
bun run dev           # http://localhost:3000
```

The dev server proxies `/v1` and `/dev-issuer` to `INZA_SERVER`
(default `http://localhost:8080`). The app works without a server; sync starts
after **Settings → Sign in (dev)**, which needs a server with `DEV_ISSUER=1`
(binary built with `--features dev-issuer`; `docker compose up` at the repo root
does this).

## Build and serve from the Rust server

```sh
bun run build         # static files in apps/web/dist/client (index.html is the SPA shell)
```

Point the server at that directory:

```sh
WEB_DIR=$PWD/apps/web/dist/client inza-server
```

With docker compose, mount it and set the variable on the `server` service:

```yaml
    volumes: ["./apps/web/dist/client:/web:ro"]
    environment:
      WEB_DIR: /web
```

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
| `VITE_AUTH_PROVIDER` | `dev` | `dev` or `workos` (AuthKit sign-in is not implemented yet). |
| `VITE_WORKOS_CLIENT_ID` | | For AuthKit. |
