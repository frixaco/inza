#!/bin/sh
# Runs the iOS unit and UI tests against a local dev server, on an iPhone
# and an iPad simulator. It starts the server (docker compose: Postgres,
# MinIO, the server with the dev issuer), waits until it issues tokens,
# runs the tests with TEST_RUNNER_INZA_SYNC_SERVER set, and stops the
# server again. Every server test makes its own accounts, so nothing has
# to be prepared by hand.
#
#   apps/ios/scripts/test-ios.sh                      everything, both devices
#   apps/ios/scripts/test-ios.sh -d ipad -o InzaUITests/SyncUITests
#   apps/ios/scripts/test-ios.sh -s /tmp/shots        with screenshots, light and dark
#   apps/ios/scripts/test-ios.sh -k                   leave the server running
#   apps/ios/scripts/test-ios.sh -n                   no server: its tests skip
#
# Options:
#   -d iphone|ipad|all   devices (default all)
#   -o TEST              only this test target, class or method (repeatable)
#   -s DIR               write UI test screenshots to DIR
#   -k                   keep the server running afterwards
#   -n                   no server
#
# Environment:
#   INZA_IOS_PHONE, INZA_IOS_PAD   simulator names or UDIDs (default: the
#                                  first available iPhone and iPad)
#   INZA_IOS_PORT                  first of 4 host ports (default 18480:
#                                  server, Postgres, MinIO, MinIO console)
#   INZA_IOS_COMPOSE_PROJECT       docker compose project (default inza-ios-test)
#   INZA_IOS_DERIVED_DATA          default: <repo>/.targets/ios-derived-data
#
# The sign-in error test expects nothing to listen on port 18499.
set -eu

here="$(cd "$(dirname "$0")" && pwd)"
ios="$(cd "$here/.." && pwd)"
root="$(cd "$ios/../.." && pwd)"

devices=all
only=""
shots=""
keep=0
server=1
while getopts "d:o:s:kn" opt; do
  case "$opt" in
    d) devices=$OPTARG ;;
    o) only="$only -only-testing:$OPTARG" ;;
    s) shots=$OPTARG ;;
    k) keep=1 ;;
    n) server=0 ;;
    *) sed -n '2,32p' "$0"; exit 2 ;;
  esac
done

port=${INZA_IOS_PORT:-18480}
project=${INZA_IOS_COMPOSE_PROJECT:-inza-ios-test}
derived=${INZA_IOS_DERIVED_DATA:-$root/.targets/ios-derived-data}
url="http://localhost:$port"

compose() {
  INZA_PORT=$port INZA_PG_PORT=$((port + 1)) INZA_S3_PORT=$((port + 2)) INZA_S3_CONSOLE_PORT=$((port + 3)) \
    docker compose -p "$project" -f "$root/docker-compose.yml" "$@"
}

stop() {
  if [ "$server" = 1 ] && [ "$keep" = 0 ]; then
    echo "Stopping the server ($project)…"
    compose down -v >/dev/null 2>&1 || true
  fi
}

# A simulator: the name or UDID in $1, else the first available device whose
# name starts with $2.
simulator() {
  xcrun simctl list devices available -j | python3 -c '
import json, sys
want, kind = sys.argv[1], sys.argv[2]
devs = [d for r in json.load(sys.stdin)["devices"].values() for d in r]
pick = [d for d in devs if want and want in (d["name"], d["udid"])] or \
       ([] if want else [d for d in devs if d["name"].startswith(kind)])
print(pick[0]["udid"] if pick else "")
' "$1" "$2"
}

if [ "$server" = 1 ]; then
  echo "Starting the server ($project, $url)…"
  compose up -d --build --wait >/dev/null
  trap stop EXIT INT TERM
  tries=0
  until curl -fs -X POST "$url/dev-issuer/token" -H 'content-type: application/json' -d '{"sub":"probe"}' >/dev/null; do
    tries=$((tries + 1))
    [ "$tries" -gt 60 ] && { echo "The server did not start: docker compose -p $project logs server" >&2; exit 1; }
    sleep 1
  done
  export TEST_RUNNER_INZA_SYNC_SERVER="$url"
fi
if [ -n "$shots" ]; then
  mkdir -p "$shots"
  export TEST_RUNNER_INZA_SCREENSHOT_DIR="$(cd "$shots" && pwd)"
fi

cd "$ios"
"$here/build-core.sh"
xcodegen generate -q

targets=""
case "$devices" in
  iphone) targets="phone" ;;
  ipad) targets="pad" ;;
  all) targets="phone pad" ;;
  *) echo "-d iphone, ipad or all" >&2; exit 2 ;;
esac

status=0
for t in $targets; do
  if [ "$t" = phone ]; then id=$(simulator "${INZA_IOS_PHONE:-}" iPhone); else id=$(simulator "${INZA_IOS_PAD:-}" iPad); fi
  [ -n "$id" ] || { echo "No $t simulator: set INZA_IOS_PHONE or INZA_IOS_PAD" >&2; exit 1; }
  log="$derived/test-$t.log"
  mkdir -p "$derived"
  echo "Testing on $t ($id); log: $log"
  # shellcheck disable=SC2086
  if xcodebuild -project Inza.xcodeproj -scheme Inza -destination "id=$id" -derivedDataPath "$derived" \
      -collect-test-diagnostics never test $only >"$log" 2>&1; then
    result=passed
  else
    result=FAILED
    status=1
  fi
  grep -E "^/.*error:|' failed \(" "$log" | head -40 || true
  # The line after each bundle's result is that bundle's total.
  summary=$(awk "/^Test Suite '.*\.xctest' (passed|failed)/ { split(\$3, a, \"'\"); getline; sub(/^[[:space:]]*/, \"\"); print \"  \" a[2] \": \" \$0 }" "$log")
  skipped=$(grep -c "' skipped" "$log" || true)
  # Known core bugs, marked XCTExpectFailure (xcodebuild prints each twice).
  expected=$(grep "^XCTExpectFailure: matcher accepted" "$log" | sort -u | wc -l | tr -d ' ')
  echo "$t: $result; skipped: $skipped; expected failures: $expected"
  echo "${summary:-  no tests ran}"
done
exit $status
