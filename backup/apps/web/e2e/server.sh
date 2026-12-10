#!/bin/sh
# Starts the Rust server for the end-to-end tests: the built web app
# (dist/client) on the same origin, the dev issuer, and the Postgres and
# MinIO of `docker compose up postgres minio` at the repository root.
# playwright.config.ts runs this; the variables are documented there.
set -eu

web=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$web/../.." && pwd)
bin=${INZA_SERVER_BIN:-$root/target/release/inza-server}
if [ ! -x "$bin" ]; then
  echo "no server binary at $bin: cargo build --release -p inza-server --features dev-issuer, or set INZA_SERVER_BIN" >&2
  exit 1
fi

port=${E2E_PORT:-8090}
export PORT=$port
export PUBLIC_URL=http://localhost:$port
export DATABASE_URL=${E2E_DATABASE_URL:-postgres://inza:inza@127.0.0.1:${INZA_PG_PORT:-5433}/inza}
export S3_ENDPOINT=http://127.0.0.1:${INZA_S3_PORT:-9000}
export S3_PUBLIC_ENDPOINT=http://localhost:${INZA_S3_PORT:-9000}
export S3_BUCKET=${E2E_S3_BUCKET:-inza-e2e}
export S3_ACCESS_KEY_ID=inza
export S3_SECRET_ACCESS_KEY=inza-secret
export S3_REGION=us-east-1
export S3_CREATE_BUCKET=1
export DEV_ISSUER=1
export WEB_DIR=$web/dist/client
# The tests sync often from many devices of one account.
export RATE_PER_SECOND=1000
export RATE_BURST=10000
export RUST_LOG=${RUST_LOG:-warn}

exec "$bin"
