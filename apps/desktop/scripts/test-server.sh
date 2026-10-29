#!/bin/sh
# The desktop tests against a real server (src/tests/live.rs, faults.rs):
# the live channel, network cuts, server restarts, 5xx/426/429, and the app
# killed in the middle of a sync or an import.
#
# Starts Postgres and MinIO with docker compose, builds the release server
# with the dev issuer (the tests start their own servers on ports
# 18630-18699), runs the tests, and removes the stack.
#
#   apps/desktop/scripts/test-server.sh [cargo test arguments]
#
# INZA_COMPOSE_PROJECT (default inza-desktop-test), INZA_PG_PORT (18601),
# INZA_S3_PORT (18602) and INZA_S3_CONSOLE_PORT (18603) choose the stack;
# INZA_KEEP_STACK=1 leaves it running.
set -eu
cd "$(dirname "$0")/../../.."
project=${INZA_COMPOSE_PROJECT:-inza-desktop-test}
export INZA_PG_PORT=${INZA_PG_PORT:-18601}
export INZA_S3_PORT=${INZA_S3_PORT:-18602}
export INZA_S3_CONSOLE_PORT=${INZA_S3_CONSOLE_PORT:-18603}
docker compose -p "$project" up -d --wait postgres minio
if [ -z "${INZA_KEEP_STACK:-}" ]; then
    trap 'docker compose -p "$project" down -v' EXIT
fi
cargo build --release -p inza-server --features dev-issuer
INZA_TEST_PG="postgres://inza:inza@127.0.0.1:$INZA_PG_PORT/inza" \
INZA_TEST_S3="http://127.0.0.1:$INZA_S3_PORT" \
INZA_TEST_SERVER_BIN="$PWD/target/release/inza-server" \
    cargo test -p inza-desktop -- tests::live tests::faults "$@"
