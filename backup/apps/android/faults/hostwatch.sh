#!/bin/sh
# Does what a test asks of the host through the proxy's marks (FaultTest
# theServerRestartsWhileTheAppIsOpen): restart=now runs the command given
# as arguments, such as `docker compose -p NAME -f ... restart server`.
# CONTROL is the proxy's control URL (http://localhost:18529 by default).
CONTROL=${CONTROL:-http://localhost:18529}
while true; do
  if [ "$(curl -s "$CONTROL/mark?k=restart")" = "now" ]; then
    curl -s -X POST "$CONTROL/mark?k=restart&v=done" >/dev/null
    echo "$(date +%T) restarting the server"
    "$@"
  fi
  sleep 0.5
done
