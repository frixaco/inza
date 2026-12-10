-- Idempotency results are kept for a limited time (`ops::IDEMPOTENCY_KEEP_MS`);
-- the hourly maintenance task finds the old rows by this index.
CREATE INDEX idempotency_created ON idempotency (created_at);
