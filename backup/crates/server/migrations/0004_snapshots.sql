-- Snapshots (SYNC_DESIGN §11). The file is in object storage at
-- `snapshots/{hash}` (hex BLAKE3 of the file); this row is its index. Every
-- server instance serves every snapshot, and a restart keeps them.
--
-- An account has at most one current snapshot (`replaced_at IS NULL`). A
-- replaced snapshot stays for a while, so that a device that is downloading
-- it in ranges can finish.
--
-- A snapshot counts as a reference to the blobs that its notes name (§10):
-- the server adds one reference per blob in `media_refs` when it stores the
-- row and removes it when it deletes the row, in the same transaction.
CREATE TABLE snapshots (
  account_id  text NOT NULL,
  hash        bytea NOT NULL,
  seq         bigint NOT NULL,
  epoch       bytea NOT NULL,
  cursor_hash bytea NOT NULL,
  digest      bytea NOT NULL,
  size        bigint NOT NULL,
  media_refs  bytea NOT NULL,              -- SHA-256 hashes, 32 bytes each
  created_at  bigint NOT NULL,
  replaced_at bigint,
  PRIMARY KEY (account_id, hash)
);
CREATE UNIQUE INDEX snapshots_current ON snapshots (account_id) WHERE replaced_at IS NULL;
CREATE INDEX snapshots_replaced ON snapshots (replaced_at) WHERE replaced_at IS NOT NULL;
