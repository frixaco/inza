# Fault and live tests

`FaultTest` and `LiveTest` run against a real local server through
`faultproxy.js`, which cuts, mutes, or holds connections and injects
statuses on request of the test. From the repository root, with
emulators at `emulator-5600` (phone) and `emulator-5602` (tablet):

```sh
# The server, its API and S3 on 18530 and 18532.
INZA_PORT=18530 INZA_PG_PORT=18531 INZA_S3_PORT=18532 INZA_S3_CONSOLE_PORT=18533 \
  docker compose -p inza-android -f docker-compose.yml -f apps/android/faults/compose.emulator.yml up -d --build
# The proxy: 18520 -> 18530, 18522 -> 18532, control on 18529.
node apps/android/faults/faultproxy.js &
# For the server-restart test only (with -e host 1).
apps/android/faults/hostwatch.sh env INZA_PORT=18530 INZA_PG_PORT=18531 INZA_S3_PORT=18532 INZA_S3_CONSOLE_PORT=18533 \
  docker compose -p inza-android -f docker-compose.yml -f apps/android/faults/compose.emulator.yml restart server &

ARGS="-e server http://10.0.2.2:18520 -e proxy http://10.0.2.2:18529"
adb -s emulator-5600 shell pm clear dev.inza.app
adb -s emulator-5600 shell am instrument -w $ARGS -e host 1 -e class dev.inza.app.FaultTest \
  dev.inza.app.test/androidx.test.runner.AndroidJUnitRunner
```

The killed-process test has two phases: `-e phase kill` (the process
dies), then set the proxy back (`curl -X POST
'localhost:18529/mode?name=api&mode=pass'`) and run
`aProcessKilledInTheMiddleOfASync2LosesNothing` with `-e phase check`
without `pm clear`.

`LiveTest` needs both emulators: start `-e role reader` on one, then
`-e role writer` on the other, with the same `-e account` and `-e deck`.
Start the tablet AVD with `-memory 4096` for this, so that both emulators
fit in memory.

The tablet AVD can grow above 6 GB of memory. `TabletTest` also runs on the
phone with a tablet-size display; reset it afterwards:

```sh
adb -s emulator-5600 shell wm size 1600x2560 && adb -s emulator-5600 shell wm density 280
# … run TabletTest …
adb -s emulator-5600 shell wm size reset && adb -s emulator-5600 shell wm density reset
```
