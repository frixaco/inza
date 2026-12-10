//! The buffered writes of a [`PgTx`]: one statement per table and kind
//! of change.

use super::*;

impl PgTx {
    /// Sends the buffered writes: one statement per table and kind of
    /// change.
    pub(super) fn flush(&mut self) -> Result<()> {
        if !self.c.dirty() {
            return Ok(());
        }
        let c = &mut self.c;
        let records = take_dirty(&mut c.dirty_records, &c.records);
        let stored_records = std::mem::take(&mut c.stored_records);
        let card_events = take_dirty(&mut c.dirty_card_events, &c.card_events);
        let remaps = take_dirty(&mut c.dirty_remaps, &c.remaps);
        let card_states = take_dirty(&mut c.dirty_card_states, &c.card_states);
        let rejections: Vec<Rejection> = c.rejections.drain().map(|(_, r)| r).collect();
        let devices: Vec<DeviceRow> = take_dirty(&mut c.dirty_devices, &c.devices)
            .into_iter()
            .filter_map(|(_, d)| d)
            .collect();
        let events = std::mem::take(&mut c.events);
        c.event_index.clear();
        let digests = std::mem::take(&mut c.dirty_digests);
        let account = std::mem::take(&mut c.account);

        self.flush_records(records, stored_records)?;
        self.flush_card_events(card_events)?;
        self.flush_remaps(remaps)?;
        self.flush_card_states(card_states)?;
        self.flush_rejections(rejections)?;
        self.flush_events(events)?;
        self.flush_devices(devices)?;
        self.flush_digests(digests)?;
        if account {
            self.flush_account()?;
        }
        Ok(())
    }

    /// `DELETE FROM {table} WHERE account_id = $1 AND {col} = ANY($2)`.
    fn delete_any(&mut self, table: &str, col: &str, ids: Vec<Vec<u8>>) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE account_id = $1 AND {col} = ANY($2)"
            )))
            .bind(self.account.clone())
            .bind(ids),
        )
        .map(|_| ())
    }

    /// Records: only the rows that differ from what Postgres holds
    /// ([`Cache::stored_records`]). A record that the transaction did not
    /// read first has its fields and tags replaced as a whole.
    ///
    /// Rows go in key order, the order of the primary keys: Postgres then
    /// adds index entries side by side instead of all over the index (the
    /// 190 000 field rows of 10 000 new notes: 40% less time).
    fn flush_records(
        &mut self,
        mut recs: Vec<(RecordKey, Option<Record>)>,
        mut stored: HashMap<RecordKey, Option<Record>>,
    ) -> Result<()> {
        if recs.is_empty() {
            return Ok(());
        }
        recs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        // Records deleted, and records whose stored rows are unknown.
        let (mut gone, mut unknown) = (KeyCols::default(), KeyCols::default());
        let mut heads = RecordCols::default();
        // New fields are inserted, changed ones updated: an upsert of every
        // row costs half as much again as an insert (10 000 new notes:
        // 190 000 field rows).
        let mut fields = FieldCols::default();
        let (mut changed, mut gone_fields) = (FieldCols::default(), FieldCols::default());
        let (mut tags, mut gone_tags) = (TagCols::default(), TagCols::default());
        for (k, new) in &recs {
            let Some(new) = new else {
                gone.push(k);
                continue;
            };
            let old = match stored.remove(k) {
                Some(old) => old,
                None => {
                    unknown.push(k);
                    None
                }
            };
            let old = old.as_ref();
            if old.is_none_or(|o| {
                (o.status, &o.version, o.last_event) != (new.status, &new.version, new.last_event)
            }) {
                heads.push(k, new);
            }
            for (fid, f) in &new.fields {
                match old.and_then(|o| o.fields.get(fid)) {
                    None => fields.push(k, *fid, f),
                    Some(x) if x != f => changed.push(k, *fid, f),
                    Some(_) => {}
                }
            }
            for tag in &new.tags {
                if !old.is_some_and(|o| o.tags.contains(tag)) {
                    tags.push(k, tag);
                }
            }
            if let Some(o) = old {
                for (fid, f) in o
                    .fields
                    .iter()
                    .filter(|(fid, _)| !new.fields.contains_key(fid))
                {
                    gone_fields.push(k, *fid, f);
                }
                for tag in o.tags.difference(&new.tags) {
                    gone_tags.push(k, tag);
                }
            }
        }
        for keys in [&gone, &unknown] {
            self.delete_keys("fields", keys)?;
            self.delete_keys("tags", keys)?;
        }
        self.delete_keys("records", &gone)?;
        if !gone_fields.rtype.is_empty() {
            self.q_exec(
                query::<Postgres>(
                    "DELETE FROM fields WHERE account_id = $1 AND (rtype, id, field) IN
                     (SELECT * FROM UNNEST($2::int4[], $3::bytea[], $4::int8[]))",
                )
                .bind(self.account.clone())
                .bind(gone_fields.rtype)
                .bind(gone_fields.id)
                .bind(gone_fields.field),
            )?;
        }
        if !gone_tags.rtype.is_empty() {
            self.q_exec(
                query::<Postgres>(
                    "DELETE FROM tags WHERE account_id = $1 AND (rtype, id, tag) IN
                     (SELECT * FROM UNNEST($2::int4[], $3::bytea[], $4::text[]))",
                )
                .bind(self.account.clone())
                .bind(gone_tags.rtype)
                .bind(gone_tags.id)
                .bind(gone_tags.tag),
            )?;
        }
        self.upsert_heads(heads)?;
        self.insert_fields(fields)?;
        self.update_fields(changed)?;
        self.insert_tags(tags)
    }

    /// `DELETE FROM {table}` the rows of the records `keys`.
    fn delete_keys(&mut self, table: &str, keys: &KeyCols) -> Result<()> {
        if keys.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE account_id = $1 AND (rtype, id) IN
                 (SELECT * FROM UNNEST($2::int4[], $3::bytea[]))"
            )))
            .bind(self.account.clone())
            .bind(keys.rtype.clone())
            .bind(keys.id.clone()),
        )
        .map(|_| ())
    }

    fn upsert_heads(&mut self, r: RecordCols) -> Result<()> {
        if r.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO records (account_id, rtype, id, bucket, status, ver, ver_ev, last_ev)
                 SELECT $1, * FROM UNNEST($2::int4[], $3::bytea[], $4::int2[], $5::int2[], $6::int8[], $7::bytea[], $8::bytea[])
                 ON CONFLICT (account_id, rtype, id) DO UPDATE SET
                   status = EXCLUDED.status, ver = EXCLUDED.ver, ver_ev = EXCLUDED.ver_ev, last_ev = EXCLUDED.last_ev",
            )
            .bind(self.account.clone())
            .bind(r.rtype)
            .bind(r.id)
            .bind(r.bucket)
            .bind(r.status)
            .bind(r.ver)
            .bind(r.ver_ev)
            .bind(r.last_ev),
        )
        .map(|_| ())
    }

    /// From [`COPY_MIN_ROWS`] rows on, by `COPY`: it costs a fifth less per
    /// row than `INSERT … UNNEST` (the 190 000 field rows of 10 000 new
    /// notes), but one more round trip, which a small flush keeps.
    fn insert_fields(&mut self, f: FieldCols) -> Result<()> {
        if f.rtype.len() >= COPY_MIN_ROWS {
            let mut rows = CopyRows::default();
            for i in 0..f.rtype.len() {
                rows.row(9)
                    .bytes(self.account.as_bytes())
                    .bytes(&f.rtype[i].to_be_bytes())
                    .bytes(&f.id[i])
                    .bytes(&f.field[i].to_be_bytes())
                    .bytes(&f.bucket[i].to_be_bytes())
                    .bytes(&f.value[i])
                    .opt(f.ver[i].map(i64::to_be_bytes).as_ref().map(|b| &b[..]))
                    .opt(f.ver_ev[i].as_deref())
                    .opt(f.last_ev[i].as_deref());
            }
            let data = rows.finish();
            return self
                .on_conn(async |c| {
                    let mut copy = c
                        .copy_in_raw(
                            "COPY fields (account_id, rtype, id, field, bucket, value, ver, ver_ev, last_ev)
                             FROM STDIN (FORMAT binary)",
                        )
                        .await?;
                    copy.send(data).await?;
                    copy.finish().await
                })
                .map(|_| ());
        }
        if f.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO fields (account_id, rtype, id, field, bucket, value, ver, ver_ev, last_ev)
                 SELECT $1, * FROM UNNEST($2::int4[], $3::bytea[], $4::int8[], $5::int2[], $6::bytea[], $7::int8[], $8::bytea[], $9::bytea[])",
            )
            .bind(self.account.clone())
            .bind(f.rtype)
            .bind(f.id)
            .bind(f.field)
            .bind(f.bucket)
            .bind(f.value)
            .bind(f.ver)
            .bind(f.ver_ev)
            .bind(f.last_ev),
        )
        .map(|_| ())
    }

    fn update_fields(&mut self, f: FieldCols) -> Result<()> {
        if f.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "UPDATE fields f SET value = u.value, ver = u.ver, ver_ev = u.ver_ev, last_ev = u.last_ev
                 FROM UNNEST($2::int4[], $3::bytea[], $4::int8[], $5::bytea[], $6::int8[], $7::bytea[], $8::bytea[])
                   AS u(rtype, id, field, value, ver, ver_ev, last_ev)
                 WHERE f.account_id = $1 AND f.rtype = u.rtype AND f.id = u.id AND f.field = u.field",
            )
            .bind(self.account.clone())
            .bind(f.rtype)
            .bind(f.id)
            .bind(f.field)
            .bind(f.value)
            .bind(f.ver)
            .bind(f.ver_ev)
            .bind(f.last_ev),
        )
        .map(|_| ())
    }

    fn insert_tags(&mut self, t: TagCols) -> Result<()> {
        if t.rtype.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO tags (account_id, rtype, id, tag, bucket)
                 SELECT $1, * FROM UNNEST($2::int4[], $3::bytea[], $4::text[], $5::int2[])",
            )
            .bind(self.account.clone())
            .bind(t.rtype)
            .bind(t.id)
            .bind(t.tag)
            .bind(t.bucket),
        )
        .map(|_| ())
    }

    fn flush_card_events(&mut self, events: Vec<(EventId, Option<CardEvent>)>) -> Result<()> {
        let (gone, live): (Vec<_>, Vec<_>) = events.into_iter().partition(|(_, e)| e.is_none());
        let gone = gone.iter().map(|(id, _)| id.to_bytes().to_vec()).collect();
        self.delete_any("card_events", "event_id", gone)?;
        let es: Vec<CardEvent> = live.into_iter().filter_map(|(_, e)| e).collect();
        if es.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO card_events (account_id, event_id, card, bucket, seq, kind, time, grade, duration, state_before, state, live)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::bytea[], $4::int2[], $5::int8[], $6::int2[], $7::int8[], $8::int2[], $9::int8[], $10::bytea[], $11::bytea[], $12::bool[])
                 ON CONFLICT (account_id, event_id) DO UPDATE SET
                   card = EXCLUDED.card, bucket = EXCLUDED.bucket, seq = EXCLUDED.seq, kind = EXCLUDED.kind,
                   time = EXCLUDED.time, grade = EXCLUDED.grade, duration = EXCLUDED.duration,
                   state_before = EXCLUDED.state_before, state = EXCLUDED.state, live = EXCLUDED.live",
            )
            .bind(self.account.clone())
            .bind(es.iter().map(|e| e.id.to_bytes().to_vec()).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.card.0.clone()).collect::<Vec<_>>())
            .bind(es.iter().map(|e| self.cb(&e.card)).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.seq as i64).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.kind.code() as i16).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.time).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.grade as i16).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.duration_ms as i64).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.state_before.clone()).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.state.clone()).collect::<Vec<_>>())
            .bind(es.iter().map(|e| e.live).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    fn flush_remaps(&mut self, remaps: Vec<(RecordId, Option<Remap>)>) -> Result<()> {
        let (gone, live): (Vec<_>, Vec<_>) = remaps.into_iter().partition(|(_, r)| r.is_none());
        self.delete_any(
            "remaps",
            "old",
            gone.into_iter().map(|(o, _)| o.0).collect(),
        )?;
        let rs: Vec<(RecordId, Remap)> = live
            .into_iter()
            .filter_map(|(o, r)| Some((o, r?)))
            .collect();
        if rs.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO remaps (account_id, old, new, bucket, seq)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::bytea[], $4::int2[], $5::int8[])
                 ON CONFLICT (account_id, old) DO UPDATE SET new = EXCLUDED.new, bucket = EXCLUDED.bucket, seq = EXCLUDED.seq",
            )
            .bind(self.account.clone())
            .bind(rs.iter().map(|(o, _)| o.0.clone()).collect::<Vec<_>>())
            .bind(rs.iter().map(|(_, r)| r.new.0.clone()).collect::<Vec<_>>())
            .bind(rs.iter().map(|(o, _)| self.cb(o)).collect::<Vec<_>>())
            .bind(rs.iter().map(|(_, r)| r.seq as i64).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    fn flush_card_states(&mut self, states: Vec<(RecordId, Option<CardState>)>) -> Result<()> {
        let (gone, live): (Vec<_>, Vec<_>) = states.into_iter().partition(|(_, s)| s.is_none());
        self.delete_any(
            "card_state",
            "card",
            gone.into_iter().map(|(c, _)| c.0).collect(),
        )?;
        let ss: Vec<(RecordId, CardState)> = live
            .into_iter()
            .filter_map(|(c, s)| Some((c, s?)))
            .collect();
        if ss.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO card_state (account_id, card, bucket, schedule, memory, answered)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::int2[], $4::bytea[], $5::bytea[], $6::bool[])
                 ON CONFLICT (account_id, card) DO UPDATE SET
                   bucket = EXCLUDED.bucket, schedule = EXCLUDED.schedule, memory = EXCLUDED.memory, answered = EXCLUDED.answered",
            )
            .bind(self.account.clone())
            .bind(ss.iter().map(|(c, _)| c.0.clone()).collect::<Vec<_>>())
            .bind(ss.iter().map(|(c, _)| self.cb(c)).collect::<Vec<_>>())
            .bind(ss.iter().map(|(_, s)| s.schedule.clone()).collect::<Vec<_>>())
            .bind(ss.iter().map(|(_, s)| s.memory.clone()).collect::<Vec<_>>())
            .bind(ss.iter().map(|(_, s)| s.answered).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    fn flush_rejections(&mut self, rs: Vec<Rejection>) -> Result<()> {
        if rs.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO rejections (account_id, event_id, bucket, seq, kind, reason)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::int2[], $4::int8[], $5::int4[], $6::text[])
                 ON CONFLICT (account_id, event_id) DO UPDATE SET
                   bucket = EXCLUDED.bucket, seq = EXCLUDED.seq, kind = EXCLUDED.kind, reason = EXCLUDED.reason",
            )
            .bind(self.account.clone())
            .bind(rs.iter().map(|r| r.event.to_bytes().to_vec()).collect::<Vec<_>>())
            .bind(rs.iter().map(|r| rejection_bucket(&r.event) as i16).collect::<Vec<_>>())
            .bind(rs.iter().map(|r| r.seq as i64).collect::<Vec<_>>())
            .bind(rs.iter().map(|r| r.kind as i32).collect::<Vec<_>>())
            .bind(rs.iter().map(|r| r.reason.clone()).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    fn flush_events(&mut self, e: Vec<StoredEvent>) -> Result<()> {
        if e.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO events (account_id, seq, device_id, device_seq, kind, kind_version, body, body_hash, outcome,
                                     pending, group_id, group_end, device_time, server_time)
                 SELECT $1, * FROM UNNEST($2::int8[], $3::bytea[], $4::int8[], $5::int4[], $6::int2[], $7::bytea[], $8::bytea[],
                                          $9::bytea[], $10::bool[], $11::bytea[], $12::bool[], $13::int8[], $14::int8[])",
            )
            .bind(self.account.clone())
            .bind(e.iter().map(|e| e.seq as i64).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.id.device.0.to_vec()).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.id.seq as i64).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.kind as i32).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.kind_version as i16).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.bytes.as_ref().map(|b| b.to_vec())).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.body_hash.to_vec()).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.outcome.to_bytes()).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.outcome.is_pending()).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.group_id.map(|g| g.to_vec())).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.group_end).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.device_time).collect::<Vec<_>>())
            .bind(e.iter().map(|e| e.server_time).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    /// Push columns belong to the registration endpoint.
    fn flush_devices(&mut self, ds: Vec<DeviceRow>) -> Result<()> {
        if ds.is_empty() {
            return Ok(());
        }
        self.q_exec(
            query::<Postgres>(
                "INSERT INTO devices (account_id, device_id, high_seq, last_seen)
                 SELECT $1, * FROM UNNEST($2::bytea[], $3::int8[], $4::int8[])
                 ON CONFLICT (account_id, device_id) DO UPDATE SET high_seq = EXCLUDED.high_seq, last_seen = EXCLUDED.last_seen",
            )
            .bind(self.account.clone())
            .bind(ds.iter().map(|d| d.device_id.0.to_vec()).collect::<Vec<_>>())
            .bind(ds.iter().map(|d| d.high_seq as i64).collect::<Vec<_>>())
            .bind(ds.iter().map(|d| d.last_seen).collect::<Vec<_>>()),
        )
        .map(|_| ())
    }

    /// A bucket digest of zero has no row.
    fn flush_digests(&mut self, buckets: BTreeSet<u8>) -> Result<()> {
        let m = self.digests.clone().unwrap_or_default();
        let (zero, set): (Vec<u8>, Vec<u8>) = buckets
            .into_iter()
            .partition(|b| m.get(b).is_none_or(|d| *d == Digest::ZERO));
        if !zero.is_empty() {
            self.q_exec(
                query::<Postgres>(
                    "DELETE FROM digest_buckets WHERE account_id = $1 AND bucket = ANY($2)",
                )
                .bind(self.account.clone())
                .bind(zero.iter().map(|b| *b as i16).collect::<Vec<_>>()),
            )?;
        }
        if !set.is_empty() {
            self.q_exec(
                query::<Postgres>(
                    "INSERT INTO digest_buckets (account_id, bucket, digest)
                     SELECT $1, * FROM UNNEST($2::int2[], $3::bytea[])
                     ON CONFLICT (account_id, bucket) DO UPDATE SET digest = EXCLUDED.digest",
                )
                .bind(self.account.clone())
                .bind(set.iter().map(|b| *b as i16).collect::<Vec<_>>())
                .bind(set.iter().map(|b| m[b].0.to_vec()).collect::<Vec<_>>()),
            )?;
        }
        Ok(())
    }

    fn flush_account(&mut self) -> Result<()> {
        let Some(row) = self.row.clone() else {
            return Ok(());
        };
        self.q_exec(
            query::<Postgres>(
                "UPDATE accounts SET epoch = $2, head_seq = $3, log_horizon = $4, event_count = $5, jumps = $6 WHERE account_id = $1",
            )
            .bind(self.account.clone())
            .bind(row.epoch.map(|e| e.0.to_vec()))
            .bind(row.head_seq as i64)
            .bind(row.log_horizon as i64)
            .bind(row.event_count as i64)
            .bind(jumps_to_bytes(&row.jumps)),
        )
        .map(|_| ())
    }
}

/// The entries of `map` that `dirty` names, with their new values;
/// empties `dirty`.
fn take_dirty<K: Clone + Eq + std::hash::Hash, V: Clone>(
    dirty: &mut HashSet<K>,
    map: &HashMap<K, Option<V>>,
) -> Vec<(K, Option<V>)> {
    dirty
        .drain()
        .map(|k| {
            let v = map.get(&k).cloned().flatten();
            (k, v)
        })
        .collect()
}

/// The keys of records, for one `… IN (SELECT * FROM UNNEST(…))`.
#[derive(Default)]
struct KeyCols {
    rtype: Vec<i32>,
    id: Vec<Vec<u8>>,
}

impl KeyCols {
    fn push(&mut self, k: &RecordKey) {
        self.rtype.push(k.rtype as i32);
        self.id.push(k.id.0.clone());
    }
}

/// Columns of `records` rows, for one `INSERT … UNNEST`.
#[derive(Default)]
struct RecordCols {
    rtype: Vec<i32>,
    id: Vec<Vec<u8>>,
    bucket: Vec<i16>,
    status: Vec<i16>,
    ver: Vec<Option<i64>>,
    ver_ev: Vec<Option<Vec<u8>>>,
    last_ev: Vec<Option<Vec<u8>>>,
}

impl RecordCols {
    fn push(&mut self, k: &RecordKey, rec: &Record) {
        let (v, ve) = ver_cols(&rec.version);
        self.rtype.push(k.rtype as i32);
        self.id.push(k.id.0.clone());
        self.bucket.push(k.bucket() as i16);
        self.status.push(rec.status as i16);
        self.ver.push(v);
        self.ver_ev.push(ve);
        self.last_ev.push(ev_col(&rec.last_event));
    }
}

/// Columns of `fields` rows.
#[derive(Default)]
struct FieldCols {
    rtype: Vec<i32>,
    id: Vec<Vec<u8>>,
    field: Vec<i64>,
    bucket: Vec<i16>,
    value: Vec<Vec<u8>>,
    ver: Vec<Option<i64>>,
    ver_ev: Vec<Option<Vec<u8>>>,
    last_ev: Vec<Option<Vec<u8>>>,
}

impl FieldCols {
    fn push(&mut self, k: &RecordKey, fid: u32, x: &Field) {
        let (v, ve) = ver_cols(&x.version);
        self.rtype.push(k.rtype as i32);
        self.id.push(k.id.0.clone());
        self.field.push(fid as i64);
        self.bucket.push(k.bucket() as i16);
        self.value.push(x.value.clone());
        self.ver.push(v);
        self.ver_ev.push(ve);
        self.last_ev.push(ev_col(&x.last_event));
    }
}

/// New field rows from which [`PgTx::insert_fields`] uses `COPY`.
const COPY_MIN_ROWS: usize = 1000;

/// Rows for one `COPY … FROM STDIN (FORMAT binary)`, in the binary copy
/// format of Postgres: each row is its column count, then each value as
/// its length (-1 for NULL) and its big-endian bytes.
#[derive(Default)]
struct CopyRows {
    buf: Vec<u8>,
}

impl CopyRows {
    fn row(&mut self, columns: i16) -> &mut Self {
        if self.buf.is_empty() {
            // Signature, flags, header extension length.
            self.buf
                .extend_from_slice(b"PGCOPY\n\xff\r\n\0\0\0\0\0\0\0\0\0");
        }
        self.buf.extend_from_slice(&columns.to_be_bytes());
        self
    }

    fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(&(v.len() as i32).to_be_bytes());
        self.buf.extend_from_slice(v);
        self
    }

    fn opt(&mut self, v: Option<&[u8]>) -> &mut Self {
        match v {
            Some(v) => self.bytes(v),
            None => {
                self.buf.extend_from_slice(&(-1i32).to_be_bytes());
                self
            }
        }
    }

    /// The data with its trailer. At least one row.
    fn finish(mut self) -> Vec<u8> {
        self.buf.extend_from_slice(&(-1i16).to_be_bytes());
        self.buf
    }
}

/// Columns of `tags` rows.
#[derive(Default)]
struct TagCols {
    rtype: Vec<i32>,
    id: Vec<Vec<u8>>,
    tag: Vec<String>,
    bucket: Vec<i16>,
}

impl TagCols {
    fn push(&mut self, k: &RecordKey, tag: &str) {
        self.rtype.push(k.rtype as i32);
        self.id.push(k.id.0.clone());
        self.tag.push(tag.to_string());
        self.bucket.push(k.bucket() as i16);
    }
}
