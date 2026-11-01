# Benchmark results, pass 8

Made with `bench.py` on an M-series Mac (14 CPUs), both binaries in turns,
`--runs 3`, without `--server` (no change in this pass touches sync).
Before: f67444b. After: c5abc02.

Pass 8 rewrites the study session's undo on the core's `undo_own`, uses the
core's `plain_text` for `note list`, and caps the device-flow answer of
`inza login`. None of them is on a timed hot path, and no row moved more
than the noise (±2%; the 5 ms rows ±6%).

Seen while measuring, a core cost: `status` (335 ms) spends almost all of
its time in `Store::media_status`, whose `missing_media` reads every record
of the store (`sample`: 159 of 161 samples).

```text
collection 10000/40/1000/2000, 14 CPUs, load [2.9, 3.96, 3.78] → [1.88, 3.5, 3.62]
before: inza-before
after:  inza-after
binary: 18.9 MB → 18.9 MB

| command                                |  before ms |   after ms |  change |  peak RSS MiB |
|----------------------------------------|------------|------------|---------|---------------|
| startup: --version                     |        4.2 |        4.1 |     -2% |         8 → 8 |
| help (topics)                          |        3.8 |        3.8 |     +0% |         8 → 8 |
| deck check 10k                         |      149.4 |      146.3 |     -2% |       27 → 27 |
| deck import 10k (empty store)          |      846.8 |      836.2 |     -1% |     179 → 180 |
| deck import 39 × 1k (total)            |     7675.6 |     7555.4 |     -2% |               |
| deck import 10k --preview (unchanged)  |      834.8 |      829.1 |     -1% |     388 → 390 |
| study --grade (next card)              |       93.6 |       93.3 |     -0% |       98 → 98 |
| study --card ID --grade                |       95.2 |       95.9 |     +1% |     101 → 101 |
| status                                 |      337.2 |      334.2 |     -1% |     279 → 274 |
| status --json                          |      335.4 |      331.8 |     -1% |     279 → 274 |
| deck list                              |       96.4 |       96.6 |     +0% |       97 → 98 |
| deck list --json                       |       97.3 |       96.4 |     -1% |       99 → 97 |
| note list 10k                          |       94.0 |       93.5 |     -1% |       98 → 98 |
| note list 10k --json                   |      154.8 |      155.5 |     +0% |     108 → 108 |
| note list --tag marker                 |       94.3 |       93.3 |     -1% |       98 → 98 |
| note show                              |        5.2 |        5.0 |     -4% |       11 → 11 |
| note show --json                       |        4.8 |        4.9 |     +2% |       11 → 11 |
| card list                              |       94.0 |       92.6 |     -1% |       97 → 97 |
| card list --limit 0 (all)              |      567.6 |      568.4 |     +0% |     184 → 187 |
| card list (all) --json                 |      527.4 |      523.0 |     -1% |     142 → 142 |
| card list --deck 10k                   |       92.2 |       91.5 |     -1% |       98 → 97 |
| card list --text                       |      459.0 |      454.6 |     -1% |      99 → 100 |
| card list --tag marker                 |       97.2 |       93.3 |     -4% |       97 → 97 |
| card list --state due --json           |       92.2 |       92.6 |     +0% |       97 → 97 |
| card list --limit 20                   |       93.2 |       93.1 |     -0% |       97 → 97 |
| card show --back                       |        5.3 |        5.0 |     -6% |       12 → 12 |
| card show --json                       |        5.1 |        5.1 |     +0% |       12 → 12 |
| card history                           |        4.9 |        4.8 |     -2% |       11 → 11 |
| tags                                   |       96.1 |       94.7 |     -1% |       96 → 97 |
| tags --json                            |       94.9 |       95.5 |     +1% |       96 → 96 |
| stats                                  |       96.6 |       97.5 |     +1% |     102 → 101 |
| stats --json                           |       95.1 |       95.1 |     +0% |     101 → 103 |
| stats --deck                           |       93.2 |       92.5 |     -1% |       97 → 97 |
| study --json --show-back               |       95.5 |       95.4 |     -0% |     101 → 103 |
| study --deck --json                    |       90.7 |       91.7 |     +1% |       98 → 98 |
| conflicts                              |       10.3 |       10.5 |     +2% |       11 → 11 |
| settings show                          |        4.8 |        4.9 |     +2% |       11 → 11 |
| deck export 10k (folder)               |      234.7 |      235.3 |     +0% |     111 → 111 |
| deck export 10k (zip)                  |      268.9 |      266.1 |     -1% |     111 → 112 |
| study (terminal), per card             |        7.1 |        7.1 |     +0% |               |
```
