// End-to-end tests (e2e/): the built web app served by the real Rust
// server, with Postgres and MinIO. A device is a browser context (its own
// OPFS database); two pages of one context are two tabs.
//
//   docker compose up -d postgres minio            # at the repository root
//   cargo build --release -p inza-server --features dev-issuer
//   bun run wasm && bun run e2e
//
// | Variable | Default | Use |
// |---|---|---|
// | `INZA_SERVER_BIN` | `target/release/inza-server` | Server binary (needs the `dev-issuer` feature). |
// | `E2E_PORT` | `8090` | Port of the server the tests start. |
// | `INZA_PG_PORT`, `INZA_S3_PORT` | `5433`, `9000` | Ports of the compose Postgres and MinIO. |
//
// Each test signs in with its own account name, so tests need no clean
// database and can run in parallel.

import { defineConfig, devices } from '@playwright/test'

const port = Number(process.env.E2E_PORT ?? 8090)

export default defineConfig({
  testDir: 'e2e',
  timeout: 60_000,
  expect: { timeout: 10_000 },
  fullyParallel: true,
  workers: process.env.E2E_WORKERS ? Number(process.env.E2E_WORKERS) : 4,
  reporter: [['list']],
  use: {
    baseURL: `http://localhost:${port}`,
    ...devices['Desktop Chrome'],
    trace: 'retain-on-failure',
  },
  webServer: {
    command: 'bun run build && sh e2e/server.sh',
    url: `http://localhost:${port}/.well-known/oauth-protected-resource`,
    reuseExistingServer: false,
    timeout: 120_000,
  },
})
