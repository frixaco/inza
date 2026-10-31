#!/bin/sh
# The CLI tests against a real server (crates/cli/tests/server.rs).
#
# Starts Postgres and MinIO with docker compose, builds and starts the
# server with the development issuer, runs the tests, then stops the server
# and removes the stack.
#
#   crates/cli/tests/server.sh [test name filter] [-- test binary arguments]
#   crates/cli/tests/server.sh --run COMMAND...
#
# --run runs COMMAND instead of the tests, with INZA_TEST_SERVER set, such
# as the benchmark: --run python3 crates/cli/bench/bench.py --bin ... .
#
# INZA_COMPOSE_PROJECT (default inza-cli-test) names the stack. The server
# listens on INZA_PORT (18200), Postgres on INZA_PG_PORT (18201), MinIO on
# INZA_S3_PORT (18202) and INZA_S3_CONSOLE_PORT (18203). The mock servers of
# the other tests use 18210-18299. INZA_TEST_THREADS (4) runs that many
# tests at once.
set -eu
cd "$(dirname "$0")/../../.."
project=${INZA_COMPOSE_PROJECT:-inza-cli-test}
port=${INZA_PORT:-18200}
export INZA_PG_PORT=${INZA_PG_PORT:-18201}
export INZA_S3_PORT=${INZA_S3_PORT:-18202}
export INZA_S3_CONSOLE_PORT=${INZA_S3_CONSOLE_PORT:-18203}

cargo build -p inza-server --features dev-issuer
[ "${1:-}" = "--run" ] || cargo test -p inza-cli --test server --no-run

server_pid=
stop() {
    [ -n "$server_pid" ] && kill "$server_pid" 2>/dev/null && wait "$server_pid" 2>/dev/null
    docker compose -p "$project" down -v
}
trap stop EXIT
docker compose -p "$project" up -d --wait postgres minio

log=$(mktemp -t inza-cli-server.XXXXXX)
PORT=$port PUBLIC_URL=http://127.0.0.1:$port DEV_ISSUER=1 \
    DATABASE_URL=postgres://inza:inza@127.0.0.1:$INZA_PG_PORT/inza \
    S3_ENDPOINT=http://127.0.0.1:$INZA_S3_PORT S3_BUCKET=inza-media S3_CREATE_BUCKET=1 \
    S3_ACCESS_KEY_ID=inza S3_SECRET_ACCESS_KEY=inza-secret S3_REGION=us-east-1 \
    RATE_PER_SECOND=1000 RATE_BURST=10000 RUST_LOG=warn \
    target/debug/inza-server >"$log" 2>&1 &
server_pid=$!
i=0
until curl -fs "http://127.0.0.1:$port/healthz" >/dev/null; do
    i=$((i + 1))
    if [ $i -gt 120 ] || ! kill -0 "$server_pid" 2>/dev/null; then
        echo "the server did not start; its log ($log):" >&2
        tail -n 50 "$log" >&2
        exit 1
    fi
    sleep 0.5
done

export INZA_TEST_SERVER=http://127.0.0.1:$port
if [ "${1:-}" = "--run" ]; then
    shift
    "$@"
    exit
fi
filter=
if [ $# -gt 0 ] && [ "$1" != "--" ]; then
    filter=$1
    shift
fi
[ "${1:-}" = "--" ] && shift
cargo test -p inza-cli --test server -- --ignored \
    --test-threads="${INZA_TEST_THREADS:-4}" $filter "$@"
