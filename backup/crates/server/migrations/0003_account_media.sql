-- Media access per account (SYNC_DESIGN §10). A presigned GET URL for a
-- blob goes only to an account that both
--   * references it: `ref_count` > 0, kept in the same sync transaction as
--     the global `media_blobs.ref_count` (live and archived notes,
--     tombstones, conflicts, retained snapshots), and
--   * has shown that it has the bytes: `uploaded`, set when one of its
--     devices committed a staged upload with the right SHA-256, or when the
--     server stored the bytes for it (API and MCP imports).
-- A reference alone is not enough: any account can write a note that names
-- a hash it learned somewhere. `POST /v1/media/missing` answers "present"
-- only for blobs that this account uploaded, so a device of another account
-- uploads the bytes itself (the stored blob is still shared).
CREATE TABLE account_media (
  account_id text NOT NULL,
  sha256     bytea NOT NULL,
  ref_count  bigint NOT NULL DEFAULT 0,
  uploaded   boolean NOT NULL DEFAULT false,
  PRIMARY KEY (account_id, sha256)
);
CREATE INDEX account_media_sha ON account_media (sha256);
