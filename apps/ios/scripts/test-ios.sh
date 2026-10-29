#!/bin/sh
# Runs the iOS unit and UI tests against a local dev server, on an iPhone
# and an iPad simulator. It starts the server (docker compose: Postgres,
# MinIO, the server with the dev issuer) and the fault proxy in front of
# it (fault-proxy.py), waits until the server issues tokens, runs the tests
# with TEST_RUNNER_INZA_SYNC_SERVER, TEST_RUNNER_INZA_FAULT_SERVER (the
# server through the proxy) and TEST_RUNNER_INZA_FAULT_PROXY (its control
# API) set, and stops both again. Every server test makes its own
# accounts, so nothing has to be prepared by hand.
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
#   INZA_IOS_PORT                  first of 7 host ports (default 18480:
#                                  server, Postgres, MinIO, MinIO console,
#                                  proxy to the server, proxy to MinIO,
#                                  proxy control)
#   INZA_IOS_COMPOSE_PROJECT       docker compose project (default inza-ios-test)
#   INZA_IOS_DERIVED_DATA          default: <repo>/.targets/ios-derived-data
#   INZA_IOS_JOBS                  xcodebuild -jobs (default 4); tests run
#                                  one at a time (no parallel testing)
#   INZA_CORE_PROFILE              the core's cargo profile (build-core.sh)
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
    *) sed -n '2,37p' "$0"; exit 2 ;;
  esac
done

port=${INZA_IOS_PORT:-18480}
project=${INZA_IOS_COMPOSE_PROJECT:-inza-ios-test}
derived=${INZA_IOS_DERIVED_DATA:-$root/.targets/ios-derived-data}
url="http://localhost:$port"

proxy_port=$((port + 4))
compose_env="INZA_PORT=$port INZA_PG_PORT=$((port + 1)) INZA_S3_PORT=$((port + 2)) INZA_S3_CONSOLE_PORT=$((port + 3)) INZA_S3_PROXY_PORT=$((port + 5))"
compose_cmd="docker compose -p $project -f $root/docker-compose.yml -f $here/compose-faults.yml"
compose() {
  env $compose_env $compose_cmd "$@"
}

proxy_pid=""
disk_dev=""
stop() {
  # The device, not the mount point: detaching the mount point unmounts
  # the volume but can leave the image attached.
  if [ -n "$disk_dev" ]; then hdiutil detach -force -quiet "$disk_dev" 2>/dev/null || true; fi
  if [ -n "$proxy_pid" ] && [ "$keep" = 0 ]; then kill "$proxy_pid" 2>/dev/null || true; fi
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
  mkdir -p "$derived"
  # The fault proxy: route server in front of the server, route s3 in
  # front of MinIO (presigned URLs name it, compose-faults.yml).
  python3 "$here/fault-proxy.py" --control $((port + 6)) \
    --route "server:$proxy_port:127.0.0.1:$port" --route "s3:$((port + 5)):127.0.0.1:$((port + 2))" \
    --restart-cmd "env $compose_env $compose_cmd restart server" >"$derived/fault-proxy.log" 2>&1 &
  proxy_pid=$!
  if [ "$keep" = 1 ]; then echo "Fault proxy: pid $proxy_pid (kill it when done)"; fi
  export TEST_RUNNER_INZA_FAULT_SERVER="http://localhost:$proxy_port"
  export TEST_RUNNER_INZA_FAULT_PROXY="http://localhost:$((port + 6))"
fi
# A 12 MB volume for the full-disk test (StorageFaultTests).
mkdir -p "$derived"
disk="$derived/full-disk"
if hdiutil create -quiet -ov -size 12m -fs HFS+ -volname inza-full "$derived/full-disk.dmg" \
  && disk_dev=$(hdiutil attach -nobrowse -mountpoint "$disk" "$derived/full-disk.dmg" | awk '/^\/dev\/disk[0-9]+[ \t]/ { print $1; exit }') \
  && [ -n "$disk_dev" ]; then
  export TEST_RUNNER_INZA_FULL_DISK="$disk"
else
  disk_dev=""
fi
trap stop EXIT INT TERM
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
      -jobs "${INZA_IOS_JOBS:-4}" -parallel-testing-enabled NO \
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
