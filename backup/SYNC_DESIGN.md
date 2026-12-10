# Sync Design

This document specifies how Inza devices and the server keep one account in
agreement. It refines the "Sync and data" section of [ABOUT.md](ABOUT.md).
Deck import rules are in [DECK_DESIGN.md](DECK_DESIGN.md).

## 1. Goals

In order of priority:

1. **No data loss.** An event that a device committed is never lost. A retry,
   crash, network failure, server restore, or bug does not delete it.
2. **Convergence.** All replicas of one account reach the same state when
   they have the same events.
3. **No silent overwrite.** A different edit to the same field of a note or
   setting becomes a conflict that the learner resolves.
4. **Speed.** One round trip for a normal sync. Changes reach other online
   devices in less than 2 seconds.
5. **Small payload.** Send only changed fields, in compact binary.

Non-goals: a general CRDT, shared editing between accounts, end-to-end
encryption.

## 2. Comparison with Anki

Anki sync is in `anki/rslib/src/sync`. These properties make it slow or
fragile:

| Property | Anki | Inza |
|---|---|---|
| Round trips per sync | 7 or more, in sequence: `meta`, `start`, `applyChanges`, chunks down, chunks up, `sanityCheck`, `finish` | 1 (more only for large backlogs) |
| Batch size | 250 items per chunk (`CHUNK_SIZE`) | Up to 1 MiB per batch |
| Unit of change | Full row as JSON | Changed fields as CBOR |
| Change tracking | Per-row USN, −1 = pending | Per-device sequence plus server sequence |
| Failure in the middle | Full rollback; next sync starts again | Resume from the last ack |
| Schema change | Full sync: one side overwrites the other | Normal event |
| Integrity check fails | Full sync | Repair of the bucket that differs |
| Conflict rule | Newer device `mtime` wins, silently | Server order; learner chooses |
| Media | Separate protocol, zips of 25 files, in sequence | Content-addressed, parallel, on demand |
| Freshness | Manual or timer | Live stream and push |

## 3. Terms

| Term | Meaning |
|---|---|
| Account | One user's data. Sync never crosses accounts. |
| Replica | A full copy of an account: each device (SQLite) and the server (Postgres). |
| Device | One install of an Inza client. It has a `device_id` (UUIDv7). |
| Server device | A reserved `device_id` per account. The server uses it for writes from MCP, the CLI, and the API. |
| Event | One change. Its ID is `(device_id, device_seq)`. |
| `device_seq` | A per-device counter. It starts at 1 and has no gaps. |
| `seq` | The server's per-account counter. The server gives one `seq` to each event that it stores. It sets the global order. |
| Outcome | What the server did with an event (§6.4). |
| Cursor | The highest `seq` that a device has applied. |
| Epoch | An ID for the server's copy of the log (§9.2). |
| Record | A versioned object: note, card, deck, setting, note type, conflict. |
| Version | The `seq` of the last change to a field. A record's version is the highest version of its fields and tags. |

The server is the only authority for order. Device clocks never decide which
edit wins.

## 4. Data classes

Each kind of data has one merge rule.

| Class | Examples | Merge rule |
|---|---|---|
| Append-only | Review events | Never conflict. Never rejected. Duplicates are removed by event ID. |
| Schedule state | Due date, interval, card state | Derived from review and schedule events (§7). Never a learner conflict. |
| Versioned records | Note fields, masks, deck settings, study options, user settings, card flags | Per-field check against the base version (§6). |
| Sets | Tags on a note | Add and remove per tag. Never conflict. |
| Deletes and archive | Note, card, deck | Tombstone or archive entry with the last contents (§6.3). |
| Media | Images, audio, video | Content-addressed blobs (§10). |

## 5. Events

### 5.1 Envelope

| Field | Type | Notes |
|---|---|---|
| `device_id` | UUID | Event ID, part 1 |
| `device_seq` | u64 | Event ID, part 2 |
| `kind` | u16 | Event kind |
| `kind_version` | u8 | Schema version of the body |
| `device_time` | i64 ms | For display and review order only |
| `group_id` | UUID, optional | Events that apply together (§5.3) |
| `body` | CBOR map | Integer keys |

The device encodes an event one time. The outbox stores these exact bytes,
and every send uses them. `body_hash` is the BLAKE3 hash of these bytes. The
device never encodes an event again, so a library update cannot change the
hash.

### 5.2 Kinds

| Kind | Body |
|---|---|
| `review` | Card ID, grade, duration, the card's schedule state before and after |
| `review_undo` | Event ID of the review to undo |
| `schedule_set` | Card ID and new schedule state: reset, forget, set due date, reposition |
| `card_remap` | Old card ID to new card ID. Moves scheduling and history (renames, note type changes) |
| `review_history_delete` | Card IDs. Deletes their review history permanently. Explicit learner action only |
| `record_create` | Record type, record ID, all fields |
| `record_edit` | Record type, record ID, and per changed field: field ID, base version, new value |
| `record_delete` | Record type, record ID, base version |
| `record_archive` / `record_restore` | Record type, record ID, base version |
| `tags_change` | Note ID, tags to add, tags to remove |
| `conflict_resolve` | Conflict ID, and per field: base version, chosen value |
| `fsrs_params_set` | Deck preset, parameters, fsrs-rs version |

- Fields have stable IDs, not names. A field rename is a `record_edit` on the
  note type. It is not a schema change and does not force a full sync.
- Remembered import choices (such as Keep) and the package base of a note are
  fields of the note record.

### 5.3 Groups

An operation that must apply as one unit uses one `group_id`. Examples: a deck
import, a note type change with its card remaps.

- The device commits all events of a group in one SQLite transaction.
- The device sends a group in one batch when it fits (§8.6). A large import
  can span batches. The last event of a group has a `group_end` flag.
- The server applies a group only when it has all events of the group. Until
  then, it stores them as pending. Receivers do the same.
- This keeps the DECK_DESIGN rule on all replicas: there is never a
  half-updated deck.
- When the server rejects a group (§9.5), it rejects every member except a
  `review`. A review is never rejected (§7, §9.5) and changes no deck, so it
  is applied on its own.

### 5.4 Write path on a device

The device writes the change and its outbox row in **one SQLite
transaction**. The UI never shows a change that is not in the outbox.

## 6. Records and conflicts

### 6.1 Edit check on the server

For each field in a `record_edit` or `conflict_resolve`:

1. If the field version is equal to the base version, the server applies the
   new value. The field version becomes the new `seq`.
2. If the field version is newer, and the current value is equal to the new
   value, there is no change and no conflict.
3. If the field version is newer, and the values differ, the server keeps the
   current value (first push wins). It creates a **conflict** with both
   values.

Edits to different fields of the same note merge with no conflict. This is
the same per-field rule as deck re-import in
[DECK_DESIGN.md](DECK_DESIGN.md#learner-edits).

If the note's type changed after the base version, the whole note is one
conflict, as in DECK_DESIGN.

### 6.2 Conflicts

- A conflict is a record. It syncs to all devices like other records.
- Inza shows each open conflict side by side. The learner chooses one value,
  or writes a new value.
- `conflict_resolve` goes through the §6.1 check. If another edit changed the
  field after the conflict, the resolve becomes a new conflict. Two devices
  that choose the same value cause no change.
- An open conflict does not block sync or study.

### 6.3 Deletes and archive

- A delete stores a tombstone with the last contents of the record. A
  tombstone is a record. It counts as existing for all checks.
- An edit to a deleted record, or a delete with a stale base, creates a
  conflict: "deleted on device A, edited on device B". The learner can keep
  the delete or restore the record with the edit.
- Archive and restore follow the card rules in
  [DECK_DESIGN.md](DECK_DESIGN.md#cards).
- Tombstones are kept for the life of the account. Re-import uses them.

### 6.4 Outcomes

The server stores an outcome with each event. The outcome is final. Every
replica applies the outcome. No replica runs the §6.1 check again.

An outcome contains:

- The fields applied, with their new versions.
- The conflict IDs created.
- `rejected(reason)`, if the server rejected the event (§9.5).
- The `device_time` after the clock guard (§7).
- `pending` for an incomplete group, then the final outcome when the group is
  complete.

## 7. Reviews and schedule state

Two devices can review the same card while offline. This is normal and is not
a learner conflict.

- All `review` events are kept.
- **Schedule state** (due, interval, card state) comes from the live (not
  undone) `review` or `schedule_set` event with the highest
  `(device_time, device_id, device_seq)`. The device stored this state when it
  created the event, so fuzz and load balancing do not run again.
- **FSRS memory state** (stability, difficulty) is computed again by replay of
  the live reviews since the last reset, in `device_time` order. This replay
  is deterministic, because all clients pin the same fsrs-rs version.
- If no live event remains, the card is new again.
- `review_undo` removes a review from both rules. A device can undo only its
  own reviews.
- A review of a card that another device deleted is not rejected. The server
  restores the card as an archived, answered card, as DECK_DESIGN requires for
  answered cards.

**Clock guard.** If `device_time` is more than 5 minutes after `server_time`,
the server sets `device_time` to `server_time` in the outcome and keeps the
original value. A device with a bad clock cannot move a card into the future,
and no review is lost. For a member of a group (§5.3), `server_time` is the
time the server received that member, not the time the group completed.

## 8. Protocol

### 8.1 Transport

| Channel | Use |
|---|---|
| `POST /v1/sync` (HTTPS) | Push and pull. Always available. |
| `GET /v1/sync/live` (WebSocket) | Live push and pull while the app is open. |
| APNs / FCM silent push | Wakes a device in the background. Body: account head `seq` only. |

Every request carries a WorkOS JWT, the protocol version, and the client
version. A WebSocket checks the JWT when it opens. When the token expires, the
server closes the socket with code 4001, and the client opens it again with a
new token.

### 8.2 Sync request and response

Request:

```text
epoch            server epoch that the device knows (or none)
cursor           highest seq that the device applied
cursor_hash      body_hash of the event at cursor
batch            outbox events in device_seq order (§8.6)
```

Response:

```text
epoch            current server epoch
from_cursor      equal to the request cursor
device_high_seq  highest device_seq that the server has for this device
results          per sent event: stored(seq, outcome) | unsupported | gap | device_id_clash
events           events after cursor, in seq order, with outcomes (§8.6)
head             highest seq in the account
digest           confirmed-state digest at head; only when events reach head (§9.1)
```

- `events` includes the requester's own events. For those, the server sends
  only the event ID, `seq`, and outcome, not the body.
- If the event ID exists with the same `body_hash`, the result is
  `stored(seq, outcome)` with the **original** outcome, including `rejected`
  and conflict IDs. A retry gives the same answer as the first request.
- The client sends the next request while its outbox has unsent events or
  `events` ends before `head`. A normal sync uses one request.

### 8.3 Server processing

For each request, the server:

1. Checks the JWT, the protocol version, and the epoch (§9.2).
2. Opens a transaction and takes the account lock
   (`SELECT … FOR UPDATE` on the account row).
3. Checks `cursor_hash` against the event at `cursor`. If it differs, it
   answers `reset` (§9.2).
4. For each event, in `device_seq` order:
   - If the event ID exists with the same `body_hash`: result `stored` with
     the original outcome.
   - If the event ID exists with a different `body_hash`: stop, result
     `device_id_clash` (§9.4).
   - If `device_seq` is not `device_high_seq + 1`: stop, result `gap`.
   - If the server does not know the `kind` or `kind_version`: stop, result
     `unsupported`. The event does not use its `device_seq`.
   - Else: validate the event with the shared Rust core, compute its outcome,
     give it the next `seq`, and update the digest. An invalid event is stored
     with outcome `rejected`. It does not block later events.
5. Commits.
6. In one `REPEATABLE READ` read-only transaction, reads events after
   `cursor` and, if they reach `head`, the digest.
7. Notifies live sockets and push targets of the account.

The account lock gives each account a strict `seq` order. A Postgres
`SEQUENCE` does not: a later `seq` can commit first, and a cursor can then
skip an event.

### 8.4 Client state: confirmed plus outbox

The device keeps two layers:

- **Confirmed state.** Built only from pulled events and their outcomes, in
  `seq` order. It is equal to the server state at the cursor.
- **Local view.** The confirmed state plus the unacked outbox events applied
  on top. The UI shows the local view.

After each pull, the device rebuilds the local view only for the records that
the pulled events or the outbox touch. This model makes these cases correct
with no special code:

- The server rejects an event or creates a conflict: the confirmed state has
  the server's result.
- A tag is added on one device and removed on another: both devices apply
  the events in `seq` order and get the same result.
- A snapshot install or a digest repair replaces the confirmed state. The
  outbox is applied on top again, so no pending change disappears.

### 8.5 Client processing

1. In one SQLite transaction:
   - applies `events` and their outcomes to the confirmed state, in `seq`
     order;
   - moves the cursor;
   - marks sent events as acked;
   - rebuilds the affected local view.
2. Shows each `rejected` outcome and each new conflict in the sync issues
   list.
3. Compares the digest, if present (§9.1).

Only one sync request is in flight per device. A live message applies only if
its `from_cursor` is equal to the device cursor. Else the device drops it and
runs one `POST /v1/sync`.

A crash at any step is safe. The next request sends the same unacked events
and the same cursor, and gets the same results.

The core runs a sync as steps: it gives one request at a time (a sync
round, a snapshot range, bucket digests or items, a repair report) and
takes its reply. A client with blocking HTTP (mobile, desktop, CLI) runs
the steps in a loop. The web worker sends each request with `fetch` and
runs other operations of the store between steps, so a snapshot, a repair,
or a new device ID never blocks it for one long request. The steps are the
same in both cases. A repair whose device pulled other events between its
steps is dropped, and the next round compares the digests again. While a
step waits for its reply, the client sends no live request.

### 8.6 Size limits

- The core refuses to create an event larger than 512 KiB before
  compression. Media goes in blobs, not in events.
- A batch, and the `events` in a response, are at most 1 MiB before
  compression. A batch always holds at least one event.
- The server stops decompression after 16 MiB and rejects the request.
- Maximum 10 000 events per batch.

### 8.7 Live channel

- While the app is open, the client keeps one WebSocket.
- Messages in both directions use the same body as §8.2.
- The server sends new events of the account to each open socket.
- The client sends a batch 2 seconds after the last change (debounce), and
  at once when the app goes to the background.
- If the socket fails, the client uses `POST /v1/sync` and opens the socket
  again with backoff.

### 8.8 Sync triggers

- App start and return to foreground.
- Network becomes available.
- Silent push.
- Local change (debounced, §8.7).
- Every 5 minutes while open, if no socket.

## 9. Integrity and recovery

### 9.1 Digest

- Each replica keeps a digest of its confirmed state: the sum, modulo
  2^256, of `BLAKE3(record_type, record_id, field_id, field_version,
  value_hash)` over all fields, tags, tombstones, conflicts, and review event
  IDs. A sum updates in constant time for each change. Unlike XOR, a sum does
  not hide an item that is stored two times.
- The account digest is the sum of 256 bucket digests. The bucket is the first
  byte of the record ID hash, or of the card ID for a review.
- The device compares its confirmed digest with the server digest at `head`.
  The outbox does not affect the confirmed state, so the compare works with
  unsent changes.
- If the digests differ, the device gets the 256 bucket digests. For each
  bucket that differs, it gets all records and review event IDs in the bucket
  and replaces them in the confirmed state. Then it rebuilds the local view.
  This repairs drift from a bug without a full sync.
- The device reports each repair to the server log, because each repair is a
  bug.

### 9.2 Server restore

A point-in-time restore, or a failover that loses the last commits, can move
the server back in time. Devices then have events that the server does not
have, and `seq` values can be used again for different events.

**Detection:**

- The epoch is derived from the Postgres system identifier and timeline ID.
  A restore changes it with no manual step.
- `cursor_hash` (§8.3) detects a `seq` that now holds a different event, also
  when the epoch did not change.
- `device_high_seq` lower than the device's highest acked `device_seq` means
  that the server lost events from this device.

**Server action:** at the first start on a new epoch, the server moves
`head_seq` of each account up by 2^40. Base versions from before the restore
are then always older than every new version, so a stale edit becomes a
conflict and never overwrites a value silently.

**Device action** on any detection:

1. Sends again its retained events after `device_high_seq` (§9.3).
2. Installs a snapshot (§11) and sets its cursor to the snapshot `seq`.
3. Applies the outbox on top, and runs the digest compare.

### 9.3 Outbox retention

A device deletes an acked outbox row only when both are true:

- 30 days or more have passed since the ack.
- A sync after that time confirmed the same epoch and a `device_high_seq`
  equal to or higher than the row's `device_seq`.

A device that is offline for a long time keeps its rows until it can confirm
this. Then a restore while the device is offline cannot lose its events.

### 9.4 Device ID clash

A backup restore of a phone can give two installs the same `device_id`. The
server detects this when an event ID exists with a different `body_hash`. The
device also treats `device_high_seq` ≥ its `next_device_seq` as a clash.

On a clash, the device:

1. Makes a new `device_id`.
2. Gives new IDs to its unacked events, and updates event ID references
   inside the outbox (for example in `review_undo`).
3. Syncs again.

The outbox key includes `device_id`, so retained rows with the old ID stay
correct for §9.2.

**Web tabs:** only one tab per origin opens the database. It holds a Web
Locks API lock. Other tabs send their operations to that tab through a
`BroadcastChannel`. So two tabs never share a `device_seq` counter.

### 9.5 Rejected events

- The server rejects an event only when the shared core says that it is
  invalid. A `review` is never rejected (§7). A record that has a tombstone
  counts as existing (§6.3).
- The server stores the rejected event. Nothing is deleted.
- The device shows the reason and the lost value in the sync issues list. The
  confirmed state already has the server's value (§8.4).

### 9.6 Version skew

- The protocol version is an integer. The server supports the current version
  and the one before it. An older client gets HTTP 426 and an "Update Inza"
  message. It keeps its outbox until it updates.
- A server that does not know an event `kind` or `kind_version` answers
  `unsupported` (§8.3). The device keeps the event in its outbox and tries
  again later. This covers a server rollback.
- A device that pulls an event with an unknown `kind` or `kind_version` stops
  applying pulled events. It continues to push and asks the learner to
  update. It does not skip the event, because that would make its state
  diverge.
- CBOR maps use integer keys. A device keeps unknown keys when it stores a
  pulled event.

### 9.7 Retry and backpressure

- Exponential backoff with full jitter: 1 s base, 5 minute cap.
- The server returns 429 with `Retry-After` when an account sends too much.

### 9.8 Web storage

- The web client calls `navigator.storage.persist()`. If the browser refuses,
  the app shows a warning in settings.
- The 2-second debounce keeps unsynced changes small if the browser deletes
  storage.

## 10. Media

- A blob ID is the SHA-256 of the file. Notes reference blobs by ID.
- **Upload:**
  1. The device asks the server which IDs are missing.
  2. The server returns presigned PUT URLs to a staging key,
     `uploads/{account_id}/{uuid}`. Files larger than 16 MiB use multipart
     upload.
  3. The device uploads up to 6 files in parallel. A multipart upload
     continues after a failure.
  4. The device calls `POST /v1/media/commit`. The server reads the staged
     object and checks the SHA-256. If it matches, the server copies it to
     `blobs/{sha256}`, only if that key does not exist. Then it deletes the
     staged object.
- No URL ever writes to `blobs/`. So no account can change a blob that
  another account uses, and a wrong file never becomes available.
- A note event can sync before its media is available. Other devices show a
  placeholder until the blob is available.
- **Download:** on demand, through presigned GET URLs, in parallel. On Wi-Fi,
  the device prefetches media for cards due in the next 7 days. The device
  checks the hash after each download.
- **References:** live notes, archived notes, tombstones, conflicts, and
  retained snapshots all count as references.
- **Delete:** the server deletes a blob only when its reference count has
  been 0 for 30 days. Railway Buckets have no versioning, so this delay is the
  only protection against a bad delete. Staged uploads older than 7 days are
  deleted.
- Size limit: 100 MiB per file.

## 11. New device and snapshots

A new device does not replay the full log.

1. The server builds a SQLite snapshot of the confirmed state at `seq` S,
   with the shared Rust core. It caches the snapshot until the account
   changes a lot.
2. The device downloads it in ranges, so the download can continue after a
   failure. It checks the hash and the digest at S.
3. The device sets its cursor to S, applies its outbox on top, and syncs
   normally.

A device whose cursor is older than the server log retention also uses a
snapshot. It keeps its outbox and sends it as usual. Stale edits become
conflicts. No local change is lost.

**Log retention on the server:** review events, tombstones, conflicts, and
rejected events are kept for the life of the account. Other events are kept
for 90 days. After that, the record tables and snapshots hold their result.

## 12. Wire format

- Body: CBOR (`ciborium`) with integer keys.
- A body of 256 bytes or more is a zstd frame, level 3. A smaller body is not
  compressed, because zstd gains almost nothing on a small body.
- The type is explicit: `Content-Type: application/vnd.inza.sync+cbor` or
  `application/vnd.inza.sync+cbor+zstd`. Inza does not use
  `Content-Encoding`, so browsers and proxies do not change the body.
- WebSocket messages use the same format. Each message is independent. There
  is no compression state per socket, so the server memory per socket stays
  small.
- The Rust core does all encoding and decoding on all platforms, including
  web (WASM).
- Typical size: a review event is about 40 bytes.

## 13. Storage sketch

**Postgres (server):**

```text
accounts(account_id, epoch, head_seq, digest)
devices(account_id, device_id, high_seq, push_token, last_seen)
events(account_id, seq, device_id, device_seq, kind, kind_version,
       body, body_hash, outcome, group_id, device_time, server_time)
       unique (account_id, device_id, device_seq)
records, fields, tags, card_events, card_state, remaps, rejections,
digest_buckets
media_blobs(sha256, size, ref_count, zero_since)
media_uploads(account_id, staging_key, sha256, created_at)
account_media, snapshots
undo_log, idempotency, confirm_tokens       -- API and MCP writes
```

A tombstone is a `status` of a row in `records`. A conflict is a record of
its own record type.
An idempotency row has an owner and a claim time from the database clock; a
result is kept for 7 days.

**SQLite (device):**

```text
sync_state(device_id, epoch, cursor, cursor_hash, next_device_seq)
outbox(device_id, device_seq, bytes, body_hash, acked_at, confirmed_at)
confirmed (c_*): records, fields, tags, card_events, card_state, remaps,
                 rejections, digest, pending
local view (l_*): the same tables, rebuilt from confirmed + outbox
media_local(sha256, status, last_used)
core_media      -- local media blobs
core_undo       -- the app undo stack (ABOUT.md, Sync and data)
core_changes    -- changed keys, so each connection reloads only those
core_queue      -- one narrow row per card of the local view: status,
                   suspended, buried, position, schedule
```

`core_queue` holds what the study queue needs of each card, so a cold
start reads one narrow table instead of every card field. Triggers on
`l_records` and `l_card_state` keep it equal to the local view: the device
writes a record's `l_records` row after its fields, and again after any
change of a field, and a change of the card state updates the schedule. A
database from before it gets the table, filled from the local view, when it
is opened.

## 14. Testing

- **Deterministic simulation.** A test harness runs the server and N devices
  in one process, with simulated time, network, and storage. It injects lost,
  duplicated, and late messages, crashes between any two writes, clock skew,
  device ID clashes, server restores, and server rollbacks. After each run, it
  checks:
  - every event that a device committed is on the server, with an outcome;
  - all confirmed states have the same digest as the server;
  - every local view is equal to its confirmed state plus its outbox;
  - every conflict and rejection is visible on every device.
- **Fuzzing** of the CBOR decoder and of event validation.
- **Load test:** 100 000 cards, a 10 000 note import, and 1 000 concurrent
  live sockets.
- Sync is not ready until the simulation runs for 24 hours with no failure.

## 15. Not verified

These facts affect the design and need a check before implementation:

- Whether Railway Postgres high-availability failover can lose committed
  transactions. §9.2 handles this case in both outcomes.
- Whether Railway Buckets support conditional PUT (`If-None-Match`). If yes,
  the copy in §10 step 4 can use it.
- The point-in-time recovery window on Railway. §9.3 does not depend on it.
