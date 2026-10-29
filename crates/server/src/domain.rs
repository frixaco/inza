//! The seam to the domain layer (`crates/core`).
//!
//! inza-sync is generic over records; the core gives fields their meaning
//! through [`Hooks`]: the record schema (card type, note type field), the
//! validator of §9.5, the FSRS memory replay of §7, and media references
//! for reference counting (§10).
//!
//! Until the server links the core, [`hooks`] uses inza-sync's permissive
//! defaults: structural checks only, no memory replay, no media references.
//! To plug the core in, return its hooks here (they must be the same hooks
//! that devices use, so every replica computes the same state). Nothing
//! else in the server changes.

use inza_sync::hooks::{Hooks, Schema};
use inza_sync::types::RecordType;

/// The record type of cards. It must match the core's schema
/// (`inza_core::schema::CARD`), because reviews name cards by this type.
pub const CARD_TYPE: RecordType = 3;

/// The hooks that the server replica runs with.
pub fn hooks() -> Hooks {
    Hooks::new(Schema::new(CARD_TYPE))
}
