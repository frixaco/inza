//! inza-core: the one shared domain layer of every Inza client and the
//! server.
//!
//! It gives meaning to the generic records of `inza-sync`: decks, notes,
//! cards, presets, user settings, and note types, with stable field IDs
//! ([`schema`] has the table). It plugs the domain into sync through
//! [`hooks`] (validation with the deck format rules, FSRS memory replay,
//! media references, the note type field), and offers the operations that
//! every entry point calls on a [`Store`]:
//!
//! - decks and notes: [`Store::create_deck`], [`Store::create_note`],
//!   [`Store::edit_note`], [`Store::delete_note`], [`Store::archive_note`],
//!   [`Store::restore_note`], tags ([`Store::change_tags`],
//!   [`Store::rename_tag`]);
//! - study: [`Store::queue`], [`Store::show_card`], [`Store::answer`],
//!   [`Store::undo`], [`Store::suspend`], [`Store::bury`],
//!   [`Store::forget`], [`Store::set_due`], [`Store::reposition`],
//!   [`Store::delete_review_history`], [`Store::deck_counts`];
//! - [`Store::conflicts`] and [`Store::resolve_conflict`];
//! - [`Store::search`], [`Store::stats`], [`Store::optimize`];
//! - import ([`import::prepare`] → [`Store::preview_import`] →
//!   [`Store::apply_import`]) and export ([`Store::export_files`]);
//! - media blobs ([`Store::put_media`], [`Store::get_media`]);
//! - sync ([`Store::sync`], with [`http::HttpTransport`] for apps, or as
//!   steps with [`Store::sync_job`]) and
//!   media sync ([`Store::sync_media`], [`Store::fetch_media`],
//!   [`Store::media_status`]; see [`media`]).
//!
//! The store keeps no state in memory: every operation reads the local
//! view and writes one commit (one SQLite transaction with its outbox
//! rows, SYNC §5.4).

pub mod api;
pub mod browse;
pub mod codec;
pub mod error;
pub mod export;
pub mod hooks;
pub mod http;
pub mod import;
mod index;
pub mod media;
pub mod model;
pub mod ops;
pub mod render_map;
pub mod schema;
pub mod store;
pub mod study;
mod validate;

pub use browse::{
    CardRow, ConflictEntry, DayReviews, FieldChoice, LostChange, LostField, REVIEW_HISTORY_DAYS,
    RejectedEntry, SearchCounts, SearchPage, SearchQuery, StateFilter, Stats,
};
pub use error::{Error, Result};
pub use export::ExportOptions;
pub use hooks::core_hooks;
pub use import::{ImportChoices, ImportPreview, ImportReport, PreparedImport};
pub use media::{MediaDownload, MediaStatus, MediaSyncOptions, MediaSyncReport};
pub use model::{
    AssetRef, Assets, CardRecordView, DeckView, NoteView, PresetView, RecordStatus,
    UserSettingsView,
};
pub use ops::{CardChanges, DeckEdit, NotePage, NoteQuery};
pub use store::Store;
pub use study::{AnswerResult, DeckCounts, ShownCard, StudyFilter, StudyNext, compare_typed};

pub use inza_deck as deck;
pub use inza_render as render;
pub use inza_sched as sched;
pub use inza_sync as sync;
