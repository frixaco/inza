# Benchmark results, pass 5

Made with `bench.py` on an M-series Mac (14 CPUs), both binaries in turns,
`--runs 3`, against a debug build of the server (`--server`, DEV_ISSUER=1).
Before: 9af13a2. After: e8e604d.

Pass 5 is a refactor, so most rows should not move. Rows that moved:

- `card list` and `card list --deck 10k` (text) show a page of 100 cards
  now, with a footer; the core then reads the notes of 100 rows, not of
  every match. `card list --limit 0 (all)` is the old text behaviour, and
  is unchanged. `--json` still prints every row.
- `note list 10k` (text) also shows 100 rows; the core still reads every
  note of the deck, so the gain is only the printing.
- `deck import 10k --preview` was 1218 and 909 ms here, but its code did not
  change in this pass; the earlier run of the same pair gave 1169 and 905 ms.
  It may be the order in which the binaries run.

Rows at +4% to +5% (`deck list --json`, `note list 10k --json`, `note list
--tag marker`, `study --card ID --grade`) are noise: with 9 runs in turns,
the read rows are within 1% (`note list 10k --json` 427.8 → 423.7 ms,
`deck list --json` 121.0 → 122.5 ms). The sync rows ran once each against a
debug server; again, by hand: no-op sync on the 49 000-note profile, 5 runs
in turns, median 1272 → 1303 ms, lowest 1189 → 1109 ms; full push with
`/usr/bin/time -l`, 66.6 s / 1992 MB → 67.6 s / 1990 MB.

```text
collection 10000/40/1000/2000, 14 CPUs, load [1.93, 1.79, 1.86] → [1.65, 1.82, 1.87]
before: inza-before
after:  inza-after
binary: 18.7 MB → 18.7 MB

| command                                |  before ms |   after ms |  change |  peak RSS MiB |
|----------------------------------------|------------|------------|---------|---------------|
| startup: --version                     |        5.2 |        5.0 |     -4% |         8 → 8 |
| help (topics)                          |        5.5 |        5.2 |     -5% |         8 → 8 |
| deck check 10k                         |      163.7 |      163.3 |     -0% |       47 → 47 |
| deck import 10k (empty store)          |      911.7 |      875.7 |     -4% |     207 → 205 |
| deck import 39 × 1k (total)            |     8165.1 |     8453.6 |     +4% |               |
| deck import 10k --preview (unchanged)  |     1218.0 |      909.0 |    -25% |     415 → 415 |
| study --grade (next card)              |      126.9 |      126.7 |     -0% |       98 → 98 |
| study --card ID --grade                |      132.9 |      138.9 |     +5% |     101 → 101 |
| status                                 |      450.2 |      448.0 |     -0% |     271 → 272 |
| status --json                          |      435.9 |      421.7 |     -3% |     275 → 273 |
| deck list                              |      128.2 |      129.3 |     +1% |       96 → 96 |
| deck list --json                       |      130.4 |      137.4 |     +5% |       96 → 97 |
| note list 10k                          |      547.5 |      461.9 |    -16% |     356 → 352 |
| note list 10k --json                   |      492.4 |      511.4 |     +4% |     352 → 351 |
| note list --tag marker                 |      454.2 |      474.0 |     +4% |     352 → 352 |
| note show                              |        7.1 |        7.2 |     +1% |       11 → 11 |
| note show --json                       |        6.8 |        7.0 |     +3% |       11 → 11 |
| card list                              |      660.0 |      128.8 |    -80% |      192 → 98 |
| card list --limit 0 (all)              |      629.8 |      628.5 |     -0% |     193 → 194 |
| card list (all) --json                 |      594.4 |      585.0 |     -2% |     140 → 143 |
| card list --deck 10k                   |      225.2 |      139.6 |    -38% |      118 → 98 |
| card list --text                       |      534.0 |      520.4 |     -3% |      99 → 100 |
| card list --tag marker                 |      139.3 |      129.6 |     -7% |       99 → 98 |
| card list --state due --json           |      130.2 |      129.1 |     -1% |       98 → 98 |
| card list --limit 20                   |      128.5 |      129.3 |     +1% |       98 → 98 |
| card show --back                       |        5.5 |        5.3 |     -4% |       12 → 12 |
| card show --json                       |        5.4 |        5.3 |     -2% |       12 → 12 |
| card history                           |        5.1 |        5.0 |     -2% |       11 → 11 |
| tags                                   |      121.4 |      123.9 |     +2% |       95 → 96 |
| tags --json                            |      123.1 |      122.0 |     -1% |       95 → 95 |
| stats                                  |      124.1 |      124.5 |     +0% |     100 → 100 |
| stats --json                           |      124.8 |      125.2 |     +0% |     100 → 102 |
| stats --deck                           |      121.6 |      122.4 |     +1% |       96 → 96 |
| study --json --show-back               |      124.2 |      128.4 |     +3% |     100 → 100 |
| study --deck --json                    |      119.8 |      120.8 |     +1% |       97 → 97 |
| conflicts                              |       10.5 |       10.4 |     -1% |       11 → 10 |
| settings show                          |        4.9 |        4.7 |     -4% |       10 → 10 |
| deck export 10k (folder)               |      524.1 |      523.8 |     -0% |     372 → 371 |
| deck export 10k (zip)                  |      554.6 |      550.2 |     -1% |     377 → 379 |
| study (terminal), per card             |        9.3 |        9.8 |     +5% |               |
| sync: push all, upload media           |    70903.8 |    74601.5 |     +5% |   1438 → 1904 |
| sync: pull all, download media         |    17361.4 |    17905.6 |     +3% |     665 → 666 |
| sync: nothing to do                    |     1096.3 |     1113.1 |     +2% |       34 → 34 |
```

The push of the full collection (49 000 notes, 2 000 media) peaks at about
1.9 GB of memory in both binaries. The CLI only drives the core's sync and
media upload here; this is a core cost.
