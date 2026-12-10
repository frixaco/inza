-- The undo log records every change through the API or MCP (ABOUT.md,
-- Server and agent access), also one that the core cannot undo (an
-- import, a review history deletion): its `ops` is NULL, and `undo`
-- stops at it.
ALTER TABLE undo_log ALTER COLUMN ops DROP NOT NULL;
