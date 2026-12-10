-- The call that holds a claim on an idempotency key (`ops::CoreOps::once`):
-- only that call renews the claim, stores the result, or gives the claim
-- back, so a call whose claim was taken over cannot overwrite the new one.
-- Rows from before have no owner; a claim among them is taken over when
-- it is stale.
ALTER TABLE idempotency ADD COLUMN owner text;
