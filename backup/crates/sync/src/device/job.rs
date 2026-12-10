//! A sync as steps (§8.5, §9, §11): [`SyncJob`] gives one request at a time
//! and takes its reply, so an app whose HTTP does not block (the web worker)
//! never waits inside the engine. [`Device::sync`] runs the same steps over
//! a blocking [`Transport`].

use super::{Device, MAX_ROUNDS, Next, SyncReport, Transport};
use crate::error::{Error, Result};
use crate::protocol::{
    BucketDigests, BucketItems, RepairReport, SnapshotInfo, SyncRequest, SyncResponse,
};
use crate::types::{Hash, Seq};

/// One request of a [`SyncJob`]; each is one method of [`Transport`].
#[derive(Clone, Debug, PartialEq)]
pub enum SyncCall {
    /// `POST /v1/sync`.
    Sync(SyncRequest),
    /// The description of the current snapshot.
    SnapshotInfo,
    /// `len` bytes of snapshot `hash` from `offset`.
    SnapshotRange { hash: Hash, offset: u64, len: u64 },
    /// The server's 256 bucket digests (§9.1).
    BucketDigests,
    /// The items of these buckets.
    BucketItems(Vec<u8>),
    /// The report of a repair.
    ReportRepair(RepairReport),
}

/// The reply to a [`SyncCall`] of the same kind.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncReply {
    Sync(SyncResponse),
    SnapshotInfo(SnapshotInfo),
    SnapshotRange(Vec<u8>),
    BucketDigests(BucketDigests),
    BucketItems(BucketItems),
    ReportRepair,
}

impl SyncCall {
    /// Sends the call over a blocking transport.
    pub fn send(&self, t: &mut dyn Transport) -> Result<SyncReply> {
        Ok(match self {
            SyncCall::Sync(r) => SyncReply::Sync(t.sync(r)?),
            SyncCall::SnapshotInfo => SyncReply::SnapshotInfo(t.snapshot_info()?),
            SyncCall::SnapshotRange { hash, offset, len } => {
                SyncReply::SnapshotRange(t.snapshot_range(hash, *offset, *len)?)
            }
            SyncCall::BucketDigests => SyncReply::BucketDigests(t.bucket_digests()?),
            SyncCall::BucketItems(b) => SyncReply::BucketItems(t.bucket_items(b)?),
            SyncCall::ReportRepair(r) => {
                t.report_repair(r)?;
                SyncReply::ReportRepair
            }
        })
    }
}

/// Where a [`SyncJob`] is.
enum Step {
    /// Install a snapshot or send the next sync request.
    Top,
    /// Ask for the next range of a snapshot, or install it when complete.
    Snapshot {
        info: SnapshotInfo,
        part: Vec<u8>,
    },
    /// Send this call next.
    Send(SyncCall, Wait),
    /// A call is out; its reply is awaited.
    Waiting(Wait),
    Done,
}

/// What the call in flight was.
enum Wait {
    Sync,
    Info,
    Range { info: SnapshotInfo, part: Vec<u8> },
    Digests { head: Seq },
    Items { head: Seq, diff: Vec<u8> },
    Report,
}

/// A sync until the device is up to date, a backoff is needed, a pulled
/// kind needs a newer build, or [`MAX_ROUNDS`] iterations ran: the same
/// rounds, snapshots (§11), new device IDs (§9.4) and repairs (§9.1) as
/// [`Device::sync`], one request at a time. Loop: [`SyncJob::next`] gives
/// the request to send (`None`: done, see [`SyncJob::report`]), and
/// [`SyncJob::answer`] takes its reply. Each step is short and holds no
/// transaction, so other operations of the device run between steps.
/// Only one sync request may be in flight per device (§8.5): run no live
/// request ([`Device::build_request`]) while a job waits for a reply.
///
/// A failed request ends the job with that error; a partial snapshot
/// download is kept, and the next job continues it.
pub struct SyncJob {
    step: Step,
    iterations: usize,
    report: SyncReport,
}

impl Default for SyncJob {
    fn default() -> Self {
        SyncJob::new()
    }
}

impl SyncJob {
    pub fn new() -> SyncJob {
        SyncJob {
            step: Step::Top,
            iterations: 0,
            report: SyncReport::default(),
        }
    }

    /// What the job did so far.
    pub fn report(&self) -> &SyncReport {
        &self.report
    }

    /// True when [`SyncJob::next`] has nothing left to send.
    pub fn is_done(&self) -> bool {
        matches!(self.step, Step::Done)
    }

    /// The next request, or `None` when the job is done. Pass its reply to
    /// [`SyncJob::answer`] before the next call.
    pub fn next(&mut self, dev: &mut Device) -> Result<Option<SyncCall>> {
        loop {
            match std::mem::replace(&mut self.step, Step::Done) {
                Step::Done => return Ok(None),
                Step::Waiting(w) => {
                    self.step = Step::Waiting(w);
                    return Err(Error::Invalid(
                        "answer the last sync request before asking for the next".into(),
                    ));
                }
                Step::Send(call, w) => {
                    self.step = Step::Waiting(w);
                    return Ok(Some(call));
                }
                Step::Snapshot { info, part } => {
                    if (part.len() as u64) < info.size {
                        let call = SyncCall::SnapshotRange {
                            hash: info.hash,
                            offset: part.len() as u64,
                            len: super::SNAPSHOT_CHUNK_BYTES,
                        };
                        self.step = Step::Waiting(Wait::Range { info, part });
                        return Ok(Some(call));
                    }
                    dev.install_snapshot(&info, &part)?;
                    self.report.snapshots += 1;
                    self.step = Step::Top;
                }
                Step::Top => {
                    if self.iterations >= MAX_ROUNDS {
                        return Ok(None);
                    }
                    self.iterations += 1;
                    if dev.needs_snapshot()? {
                        self.step = Step::Waiting(Wait::Info);
                        return Ok(Some(SyncCall::SnapshotInfo));
                    }
                    self.report.rounds += 1;
                    let req = dev.build_request()?;
                    self.step = Step::Waiting(Wait::Sync);
                    return Ok(Some(SyncCall::Sync(req)));
                }
            }
        }
    }

    /// Takes the reply to the request of the last [`SyncJob::next`]
    /// (`Err`: the request failed; the job ends with that error).
    pub fn answer(&mut self, dev: &mut Device, reply: Result<SyncReply>) -> Result<()> {
        let Step::Waiting(wait) = std::mem::replace(&mut self.step, Step::Done) else {
            return Err(Error::Invalid(
                "no sync request is waiting for an answer".into(),
            ));
        };
        let reply = match reply {
            Ok(r) => r,
            Err(e) => {
                if let Wait::Range { info, part } = wait {
                    dev.snapshot_part = Some((info.hash, part));
                }
                return Err(e);
            }
        };
        let wrong = || Error::Invalid("the reply does not match the sync request".into());
        self.step = match (wait, reply) {
            (Wait::Sync, SyncReply::Sync(resp)) => match dev.handle_response(resp)? {
                Next::Done => {
                    self.report.done = true;
                    Step::Done
                }
                Next::Again | Next::Snapshot => Step::Top,
                Next::Reidentify(d) => {
                    dev.reidentify(d)?;
                    self.report.reidentified += 1;
                    Step::Top
                }
                Next::Repair => match dev.complete_head {
                    Some(head) => Step::Send(SyncCall::BucketDigests, Wait::Digests { head }),
                    None => Step::Top,
                },
                Next::Backoff => {
                    self.report.backoff = true;
                    Step::Done
                }
                Next::Blocked => {
                    self.report.blocked = true;
                    Step::Done
                }
            },
            (Wait::Info, SyncReply::SnapshotInfo(info)) => {
                let part = match dev.snapshot_part.take() {
                    Some((h, b)) if h == info.hash => b,
                    _ => Vec::new(),
                };
                Step::Snapshot { info, part }
            }
            (Wait::Range { info, mut part }, SyncReply::SnapshotRange(chunk)) => {
                if chunk.is_empty() {
                    return Err(Error::Invalid("empty snapshot range".into()));
                }
                part.extend_from_slice(&chunk);
                Step::Snapshot { info, part }
            }
            (Wait::Digests { head }, SyncReply::BucketDigests(bd)) => {
                match dev.repair_buckets(head, &bd)? {
                    Some(diff) => Step::Send(
                        SyncCall::BucketItems(diff.clone()),
                        Wait::Items { head, diff },
                    ),
                    None => Step::Top,
                }
            }
            (Wait::Items { head, diff }, SyncReply::BucketItems(items)) => {
                match dev.apply_repair(head, diff, &items)? {
                    Some(report) => Step::Send(SyncCall::ReportRepair(report), Wait::Report),
                    None => Step::Top,
                }
            }
            (Wait::Report, SyncReply::ReportRepair) => {
                self.report.repairs += 1;
                Step::Top
            }
            _ => return Err(wrong()),
        };
        Ok(())
    }
}

impl Device {
    /// Starts a sync as steps ([`SyncJob`]).
    pub fn sync_job(&self) -> SyncJob {
        SyncJob::new()
    }

    /// Runs requests until the device is up to date, a backoff is needed,
    /// or [`MAX_ROUNDS`] is reached: a [`SyncJob`] over a blocking
    /// transport. Transport errors are returned; the caller retries with
    /// [`Backoff`](crate::wire::Backoff).
    pub fn sync(&mut self, t: &mut dyn Transport) -> Result<SyncReport> {
        self.run(self.sync_job(), t)
    }

    /// Downloads a snapshot in ranges (continuing a partial download) and
    /// installs it (§11), with no sync request.
    pub fn fetch_snapshot(&mut self, t: &mut dyn Transport) -> Result<()> {
        let job = SyncJob {
            step: Step::Send(SyncCall::SnapshotInfo, Wait::Info),
            // No iteration after the install.
            iterations: MAX_ROUNDS,
            report: SyncReport::default(),
        };
        self.run(job, t).map(|_| ())
    }

    /// Bucket repair (§9.1) after a sync that ended with [`Next::Repair`]:
    /// gets the server's bucket digests, then the items of each bucket
    /// that differs, replaces them in the confirmed state, and reports the
    /// repair. Returns the report that was sent, or `None` if there was
    /// nothing to repair or the server moved on (sync again first).
    pub fn repair(&mut self, t: &mut dyn Transport) -> Result<Option<RepairReport>> {
        let Some(head) = self.complete_head else {
            return Ok(None);
        };
        let mut job = SyncJob {
            step: Step::Send(SyncCall::BucketDigests, Wait::Digests { head }),
            iterations: MAX_ROUNDS,
            report: SyncReport::default(),
        };
        let mut sent = None;
        while let Some(call) = job.next(self)? {
            let reply = call.send(t);
            if let (SyncCall::ReportRepair(r), Ok(_)) = (&call, &reply) {
                sent = Some(r.clone());
            }
            job.answer(self, reply)?;
        }
        Ok(sent)
    }

    fn run(&mut self, mut job: SyncJob, t: &mut dyn Transport) -> Result<SyncReport> {
        while let Some(call) = job.next(self)? {
            let reply = call.send(t);
            job.answer(self, reply)?;
        }
        Ok(job.report)
    }
}
