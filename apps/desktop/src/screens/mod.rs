//! The app's screens. Each is a view over the shared `AppState`; it moves
//! to another screen by dispatching `app::Navigate`.

pub mod browse;
pub mod conflicts;
pub mod deck;
pub mod decks;
pub mod edit;
pub mod import;
pub mod settings;
pub mod startup;
pub mod stats;
pub mod study;
