-- Entry points besides sync (ABOUT.md, Server and agent access): the API
-- for web and CLI and the remote MCP server. Their writes go through the
-- server device like any other event; these tables only hold what the entry
-- points need on top.

-- The undo log: one row per write through the API or MCP. `ops` is the
-- core's undo record (inza-core `core_undo.ops`), replayed against the
-- current state on undo.
CREATE TABLE undo_log (
  id          bigserial PRIMARY KEY,
  account_id  text NOT NULL,
  label       text NOT NULL,
  ops         bytea NOT NULL,
  source      text NOT NULL,             -- 'api' or 'mcp'
  tool        text NOT NULL,             -- operation or tool name
  created_at  bigint NOT NULL,
  undone_at   bigint
);
CREATE INDEX undo_log_account ON undo_log (account_id, id DESC) WHERE undone_at IS NULL;

-- Results of write calls by idempotency key, per account. A repeated call
-- with the same key returns the stored result and writes nothing.
CREATE TABLE idempotency (
  account_id  text NOT NULL,
  key         text NOT NULL,
  tool        text NOT NULL,
  result      text NOT NULL,             -- JSON
  created_at  bigint NOT NULL,
  PRIMARY KEY (account_id, key)
);

-- Confirmation tokens for actions that destroy review history: a dry run
-- returns a token, the real call must pass it back.
CREATE TABLE confirm_tokens (
  account_id  text NOT NULL,
  token       text NOT NULL,
  action      text NOT NULL,
  args_hash   text NOT NULL,
  expires_at  bigint NOT NULL,
  PRIMARY KEY (account_id, token)
);
