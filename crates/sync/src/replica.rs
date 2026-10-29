//! Applying stored events to a confirmed state. The server and every device
//! use these functions with the server's outcomes, in `seq` order.

use crate::error::{Result, decode_err};
use crate::event::Event;
use crate::outcome::Outcome;
use crate::record::Rejection;
use crate::state::{Tracked, apply_event};
use crate::types::{Seq, Version};

/// Applies one stored, non-pending event from its bytes. `ver` is the
/// version that its changes get; `seq` is its own `seq`.
pub fn apply_bytes(
    t: &mut Tracked<'_>,
    bytes: &[u8],
    out: &Outcome,
    ver: Version,
    seq: Seq,
) -> Result<()> {
    if let Some(reason) = out.rejection() {
        // A rejected event may not even decode; only its envelope matters.
        let env = Event::decode_envelope(bytes)?;
        if seq > 0 {
            t.add_rejection(&Rejection {
                event: env.id,
                seq,
                kind: env.kind,
                reason: reason.to_string(),
            })?;
        }
        return Ok(());
    }
    let ev = Event::decode(bytes)?;
    apply_event(t, &ev, out, ver, seq)
}

/// Applies a complete group: the pending members (`(seq, bytes)`, by
/// `device_seq`), then the last event. All changes get the `seq` of the
/// last event as their version.
pub fn apply_group(
    t: &mut Tracked<'_>,
    members: &[(Seq, &[u8])],
    end_bytes: &[u8],
    end_out: &Outcome,
    end_seq: Seq,
) -> Result<()> {
    let ver = Version::Seq(end_seq);
    for (mseq, bytes) in members {
        let env = Event::decode_envelope(bytes)?;
        let out = end_out
            .group
            .iter()
            .find(|(s, _)| *s == env.id.seq)
            .map(|(_, o)| o)
            .ok_or_else(|| decode_err("group outcome lacks a member"))?;
        apply_bytes(t, bytes, out, ver, *mseq)?;
    }
    apply_bytes(t, end_bytes, end_out, ver, end_seq)
}
