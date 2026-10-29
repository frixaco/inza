//! The seam to the domain layer (`crates/core`).
//!
//! inza-sync is generic over records; the core gives fields their meaning
//! through [`Hooks`]: the record schema (card type, note type field), the
//! validator of §9.5, the FSRS memory replay of §7, and media references
//! for reference counting (§10). The server runs the same hooks as every
//! device, so every replica computes the same state.

use inza_sync::hooks::Hooks;
use inza_sync::types::RecordType;

/// The record type of cards (`inza_core::schema::CARD`): reviews name cards
/// by this type.
pub const CARD_TYPE: RecordType = inza_core::schema::CARD;

/// The hooks that the server replica runs with: the core's.
pub fn hooks() -> Hooks {
    inza_core::core_hooks()
}
