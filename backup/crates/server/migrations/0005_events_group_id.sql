-- A group is identified by its group_id alone: after a device ID clash
-- (SYNC §9.4) its members can be under two device IDs.
DROP INDEX IF EXISTS events_group;
CREATE INDEX events_group ON events (account_id, group_id) WHERE group_id IS NOT NULL;
