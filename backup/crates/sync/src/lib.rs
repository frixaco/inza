//! Inza sync: the protocol, the device sync engine, the server sync logic,
//! and the deterministic simulation harness of `SYNC_DESIGN.md`.
//!
//! The crate is generic over records. It knows record types (`u16`), record
//! IDs (bytes), field IDs (`u32`), opaque CBOR field values, tag sets,
//! statuses (live, archived, deleted), conflicts, card events and schedule
//! state, groups, and media references. The domain layer gives meaning to
//! fields through [`hooks`].
//!
//! - [`event`]: events (§5), encoded one time with integer CBOR keys.
//! - [`check`]: the server's per-field check and outcomes (§6, §7).
//! - [`state`]: replica storage and [`state::apply_event`], which every
//!   replica uses to apply an event with its outcome.
//! - [`protocol`], [`wire`]: messages (§8), CBOR + zstd (§12), limits,
//!   backoff.
//! - [`device`]: the device engine over SQLite (also on
//!   wasm32-unknown-unknown with OPFS).
//! - [`server`]: the server logic over a [`server::ServerStore`], with an
//!   in-memory store.
//! - [`snapshot`]: SQLite snapshots (§11). [`media`]: media (§10).
//! - [`sim`]: the deterministic simulation (§14).

pub mod builder;
pub mod cbor;
pub mod check;
pub mod device;
pub mod digest;
pub mod error;
pub mod event;
pub mod fault;
pub mod hooks;
pub mod media;
pub mod outcome;
pub mod protocol;
pub mod record;
pub mod replica;
pub mod server;
pub mod sim;
pub mod snapshot;
pub mod state;
pub mod types;
pub mod wire;

pub use error::{Error, Result};
