# Benchmark results, pass 4

Made with `bench.py` on an M-series Mac (14 CPUs), both binaries in turns.
Before: f15430c. After: 82f972c. Other work ran on the machine; the load is in each header.

## 49 000 notes, 40 decks, 2 000 media (`--runs 3`)

```text
collection 10000/40/1000/2000, 14 CPUs, load [12.54, 10.66, 14.94] → [6.07, 8.56, 13.22]
before: inza-before
after:  inza-new
binary: 18.6 MB → 18.6 MB

| command                                |  before ms |   after ms |  change |  peak RSS MiB |
|----------------------------------------|------------|------------|---------|---------------|
| startup: --version                     |        5.3 |        5.4 |     +2% |         8 → 8 |
| help (topics)                          |        5.2 |        5.6 |     +8% |         8 → 8 |
| deck check 10k                         |      164.1 |      165.6 |     +1% |       50 → 47 |
| deck import 10k (empty store)          |     1326.5 |     1265.2 |     -5% |     189 → 175 |
| deck import 39 × 1k (total)            |    18697.6 |    14137.2 |    -24% |               |
| deck import 10k --preview (unchanged)  |     1235.7 |      917.7 |    -26% |     399 → 400 |
| study --grade (next card)              |     1220.3 |     1218.2 |     -0% |     334 → 334 |
| study --card ID --grade                |      784.2 |      783.6 |     -0% |     351 → 358 |
| status                                 |     1296.5 |     1280.1 |     -1% |     351 → 355 |
| status --json                          |     1285.9 |     1264.1 |     -2% |     350 → 355 |
| deck list                              |      795.5 |      760.2 |     -4% |     370 → 381 |
| deck list --json                       |      756.9 |      762.5 |     +1% |     384 → 381 |
| note list 10k                          |      505.3 |      469.1 |     -7% |     339 → 336 |
| note list 10k --json                   |      491.9 |      460.4 |     -6% |     342 → 333 |
| note list --tag marker                 |      473.4 |      462.9 |     -2% |     333 → 333 |
| note show                              |        7.2 |        7.0 |     -3% |       11 → 11 |
| note show --json                       |        7.0 |        7.2 |     +3% |       11 → 11 |
| card list (all)                        |      945.1 |      918.3 |     -3% |     507 → 504 |
| card list (all) --json                 |      874.4 |      866.0 |     -1% |     491 → 446 |
| card list --deck 10k                   |      596.0 |      576.5 |     -3% |     360 → 362 |
| card list --text                       |      711.8 |      710.4 |     -0% |     402 → 401 |
| card list --tag marker                 |      705.4 |      700.1 |     -1% |     403 → 401 |
| card list --state due --json           |      708.4 |      699.1 |     -1% |     402 → 399 |
| card list --limit 20                   |      434.5 |      451.8 |     +4% |     322 → 322 |
| card show --back                       |        6.8 |        7.2 |     +6% |       12 → 12 |
| card show --json                       |        6.7 |        6.8 |     +1% |       12 → 12 |
| card history                           |        6.7 |        6.4 |     -4% |       10 → 11 |
| tags                                   |      240.1 |      237.9 |     -1% |     191 → 191 |
| tags --json                            |      247.5 |      244.4 |     -1% |     191 → 191 |
| stats                                  |      708.5 |      720.6 |     +2% |     350 → 356 |
| stats --json                           |      724.6 |      714.4 |     -1% |     350 → 355 |
| stats --deck                           |      698.5 |      694.3 |     -1% |     329 → 330 |
| study --json --show-back               |      516.1 |      531.9 |     +3% |     351 → 357 |
| study --deck --json                    |      481.7 |      500.4 |     +4% |     323 → 323 |
| conflicts                              |       12.5 |       12.2 |     -2% |       10 → 10 |
| settings show                          |        6.4 |        6.9 |     +8% |       10 → 10 |
| deck export 10k (folder)               |      573.1 |      572.8 |     -0% |     355 → 355 |
| deck export 10k (zip)                  |      601.1 |      611.6 |     +2% |     360 → 361 |
| study (terminal), per card             |      895.2 |      894.9 |     -0% |               |
```

## Sync: 10 000 notes, 7 decks, 500 media (`--runs 2`: one sync of each kind)

```text
collection 4000/7/1000/500, 14 CPUs, load [9.36, 8.98, 13.15] → [8.33, 9.02, 12.68]
| sync: push all, upload media           |    14982.9 |    14287.0 |     -5% |     123 → 150 |
| sync: pull all, download media         |    51789.6 |     3271.0 |    -94% |     145 → 147 |
| sync: nothing to do                    |      280.7 |      259.3 |     -8% |       15 → 15 |
```

The sync code did not change. The pull difference is one run each; the first pull was slow on the server side.
