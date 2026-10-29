-- The last event of each group (§5.3). `group_ended` and the check in the
-- pending-member queries look for it; without this index they scanned
-- every grouped event of the account.
CREATE INDEX events_group_end ON events (account_id, group_id) WHERE group_end;
