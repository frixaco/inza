# CLI benchmark results

The latest `bench.py` comparison. Made on an M-series Mac (14 CPUs), both
binaries in turns, `--runs 3`, without `--server` (sync rows not run).
Before: d8aa9e0. After: the CLI's round 10 (a hostile issuer, package, or
table; media retries). No row moved more than the noise between the two
(±2%; the 5 ms rows ±6%). Against the previous table, `status` went from
335 ms and 279 MiB to 171 ms and 101 MiB with the core's `missing_media`,
which now reads only the assets field.

Run `bench.py --help` for the options. Replace this file with the new table
after a change on a hot path.

```text
collection 10000/40/1000/2000, 14 CPUs, load [2.33, 2.04, 1.88] → [2.19, 2.06, 1.9]
before: inza-before
after:  inza-after
binary: 19.0 MB → 19.1 MB

| command                                |  before ms |   after ms |  change |  peak RSS MiB |
|----------------------------------------|------------|------------|---------|---------------|
| startup: --version                     |        4.6 |        4.6 |     +0% |         8 → 8 |
| help (topics)                          |        4.9 |        5.0 |     +2% |         8 → 8 |
| deck check 10k                         |      153.0 |      153.6 |     +0% |       27 → 30 |
| deck import 10k (empty store)          |      864.1 |      880.0 |     +2% |     180 → 179 |
| deck import 39 × 1k (total)            |     7876.5 |     7853.1 |     -0% |               |
| deck import 10k --preview (unchanged)  |      869.5 |      841.4 |     -3% |     391 → 390 |
| study --grade (next card)              |       99.4 |       99.4 |     +0% |       99 → 99 |
| study --card ID --grade                |      102.9 |      101.2 |     -2% |     101 → 101 |
| status                                 |      170.7 |      170.8 |     +0% |     101 → 101 |
| status --json                          |      170.1 |      171.3 |     +1% |     101 → 101 |
| deck list                              |      103.5 |      103.1 |     -0% |       98 → 98 |
| deck list --json                       |      104.0 |      103.3 |     -1% |       98 → 98 |
| note list 10k                          |      102.1 |      100.2 |     -2% |       98 → 98 |
| note list 10k --json                   |      161.9 |      161.5 |     -0% |     108 → 108 |
| note list --tag marker                 |       99.3 |      100.0 |     +1% |       98 → 98 |
| note show                              |        5.9 |        5.8 |     -2% |       11 → 11 |
| note show --json                       |        6.0 |        6.1 |     +2% |       11 → 11 |
| card list                              |       99.8 |       99.3 |     -1% |       98 → 97 |
| card list --limit 0 (all)              |      580.4 |      578.5 |     -0% |     187 → 187 |
| card list (all) --json                 |      533.1 |      534.1 |     +0% |     142 → 142 |
| card list --deck 10k                   |       97.5 |       97.1 |     -0% |       99 → 97 |
| card list --text                       |      470.6 |      466.4 |     -1% |      100 → 99 |
| card list --tag marker                 |       99.9 |      100.1 |     +0% |       98 → 97 |
| card list --state due --json           |       98.0 |       98.2 |     +0% |       97 → 97 |
| card list --limit 20                   |      100.9 |       99.0 |     -2% |       97 → 97 |
| card show --back                       |        6.1 |        6.0 |     -2% |       12 → 12 |
| card show --json                       |        6.0 |        6.0 |     +0% |       12 → 12 |
| card history                           |        5.7 |        5.7 |     +0% |       11 → 11 |
| tags                                   |      101.5 |      102.6 |     +1% |       97 → 97 |
| tags --json                            |      102.4 |      101.8 |     -1% |       97 → 96 |
| stats                                  |      101.8 |      101.0 |     -1% |     101 → 101 |
| stats --json                           |      101.5 |      101.5 |     +0% |     103 → 101 |
| stats --deck                           |       96.9 |       96.7 |     -0% |       97 → 97 |
| study --json --show-back               |      101.4 |      101.6 |     +0% |     101 → 101 |
| study --deck --json                    |       96.5 |       95.9 |     -1% |       98 → 98 |
| conflicts                              |       11.6 |       11.4 |     -2% |       11 → 11 |
| settings show                          |        5.8 |        5.9 |     +2% |       11 → 11 |
| deck export 10k (folder)               |      253.4 |      250.5 |     -1% |     111 → 109 |
| deck export 10k (zip)                  |      276.7 |      276.8 |     +0% |     112 → 110 |
| study (terminal), per card             |        8.0 |        7.5 |     -6% |               |
```
