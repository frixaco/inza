-- Server replica (SYNC_DESIGN §13). The layout follows the schema documented
-- in inza-sync `server::store`. Every state table also has a `bucket`
-- column, so bucket reads and repairs (§9.1) use an index.
--
-- Integer widths: record types (u16) and event kinds (u16) are `integer`,
-- field IDs (u32) and durations (u32) are `bigint`, buckets (u8) and kind
-- versions (u8) are `smallint`. `seq` and `device_seq` are `bigint`.

CREATE TABLE accounts (
  account_id   text PRIMARY KEY,
  epoch        bytea,                      -- epoch at which head_seq was last adjusted
  head_seq     bigint NOT NULL DEFAULT 0,
  log_horizon  bigint NOT NULL DEFAULT 0,
  event_count  bigint NOT NULL DEFAULT 0,
  jumps        bytea NOT NULL,             -- CBOR [[seq, epoch]]: head jumps of §9.2
  created_at   bigint NOT NULL
);

CREATE TABLE devices (
  account_id    text NOT NULL,
  device_id     bytea NOT NULL,
  high_seq      bigint NOT NULL,
  last_seen     bigint,
  push_platform text,                      -- 'apns' or 'fcm'
  push_token    text,
  PRIMARY KEY (account_id, device_id)
);

CREATE TABLE events (
  account_id   text NOT NULL,
  seq          bigint NOT NULL,
  device_id    bytea NOT NULL,
  device_seq   bigint NOT NULL,
  kind         integer NOT NULL,
  kind_version smallint NOT NULL,
  body         bytea,                      -- NULL after log pruning (§11)
  body_hash    bytea NOT NULL,
  outcome      bytea NOT NULL,             -- CBOR outcome (§6.4)
  pending      boolean NOT NULL,
  group_id     bytea,
  group_end    boolean NOT NULL,
  device_time  bigint NOT NULL,
  server_time  bigint NOT NULL,
  PRIMARY KEY (account_id, seq),
  UNIQUE (account_id, device_id, device_seq)
);
CREATE INDEX events_group ON events (account_id, device_id, group_id) WHERE group_id IS NOT NULL;

CREATE TABLE records (
  account_id text NOT NULL,
  rtype      integer NOT NULL,
  id         bytea NOT NULL,
  bucket     smallint NOT NULL,
  status     smallint NOT NULL,
  ver        bigint,
  ver_ev     bytea,
  last_ev    bytea,
  PRIMARY KEY (account_id, rtype, id)
);
CREATE INDEX records_bucket ON records (account_id, bucket);

CREATE TABLE fields (
  account_id text NOT NULL,
  rtype      integer NOT NULL,
  id         bytea NOT NULL,
  field      bigint NOT NULL,
  bucket     smallint NOT NULL,
  value      bytea NOT NULL,
  ver        bigint,
  ver_ev     bytea,
  last_ev    bytea,
  PRIMARY KEY (account_id, rtype, id, field)
);
CREATE INDEX fields_bucket ON fields (account_id, bucket);

CREATE TABLE tags (
  account_id text NOT NULL,
  rtype      integer NOT NULL,
  id         bytea NOT NULL,
  tag        text NOT NULL,
  bucket     smallint NOT NULL,
  PRIMARY KEY (account_id, rtype, id, tag)
);
CREATE INDEX tags_bucket ON tags (account_id, bucket);

CREATE TABLE card_events (
  account_id   text NOT NULL,
  event_id     bytea NOT NULL,
  card         bytea NOT NULL,
  bucket       smallint NOT NULL,
  seq          bigint NOT NULL,
  kind         smallint NOT NULL,
  time         bigint NOT NULL,
  grade        smallint NOT NULL,
  duration     bigint NOT NULL,
  state_before bytea NOT NULL,
  state        bytea NOT NULL,
  live         boolean NOT NULL,
  PRIMARY KEY (account_id, event_id)
);
CREATE INDEX card_events_card ON card_events (account_id, card);
CREATE INDEX card_events_bucket ON card_events (account_id, bucket);

CREATE TABLE remaps (
  account_id text NOT NULL,
  old        bytea NOT NULL,
  new        bytea NOT NULL,
  bucket     smallint NOT NULL,
  seq        bigint NOT NULL,
  PRIMARY KEY (account_id, old)
);
CREATE INDEX remaps_bucket ON remaps (account_id, bucket);

CREATE TABLE card_state (
  account_id text NOT NULL,
  card       bytea NOT NULL,
  bucket     smallint NOT NULL,
  schedule   bytea,
  memory     bytea,
  answered   boolean NOT NULL,
  PRIMARY KEY (account_id, card)
);
CREATE INDEX card_state_bucket ON card_state (account_id, bucket);

CREATE TABLE rejections (
  account_id text NOT NULL,
  event_id   bytea NOT NULL,
  bucket     smallint NOT NULL,
  seq        bigint NOT NULL,
  kind       integer NOT NULL,
  reason     text NOT NULL,
  PRIMARY KEY (account_id, event_id)
);
CREATE INDEX rejections_bucket ON rejections (account_id, bucket);

CREATE TABLE digest_buckets (
  account_id text NOT NULL,
  bucket     smallint NOT NULL,
  digest     bytea NOT NULL,
  PRIMARY KEY (account_id, bucket)
);

-- Media (§10). Global: blobs are shared by content address.
CREATE TABLE media_blobs (
  sha256     bytea PRIMARY KEY,
  size       bigint,                       -- set when the blob is stored under blobs/
  ref_count  bigint NOT NULL,
  zero_since bigint
);
CREATE INDEX media_blobs_unreferenced ON media_blobs (zero_since) WHERE ref_count = 0;

CREATE TABLE media_uploads (
  account_id   text NOT NULL,
  staging_key  text NOT NULL,
  sha256       bytea NOT NULL,
  size         bigint NOT NULL,
  created_at   bigint NOT NULL,
  multipart_id text,
  PRIMARY KEY (account_id, staging_key)
);
CREATE INDEX media_uploads_created ON media_uploads (created_at);
