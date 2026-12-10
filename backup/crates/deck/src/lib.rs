//! inza-deck: the Open Deck package reader, validator, and writer.
//!
//! The format is specified in `DECK_DESIGN.md`. The core API works on
//! in-memory files (path → bytes) so it runs on every platform, including
//! `wasm32-unknown-unknown`; [`load_path`] and [`write_dir`] add filesystem
//! access elsewhere.
//!
//! ```
//! let files = inza_deck::starter_deck("me/demo", "Demo");
//! let package = inza_deck::read_package(&files).expect("starter deck is valid");
//! assert_eq!(package.cards().len(), 6);
//! ```

mod cards;
mod decode;
mod error;
#[cfg(not(target_arch = "wasm32"))]
mod fs;
mod geometry;
mod hash;
mod help;
mod html;
mod ids;
mod image;
mod lang;
mod model;
mod package;
mod schema;
mod source;
mod template;
#[cfg(test)]
mod testutil;
mod validate;
mod writer;
mod yaml;

pub use cards::cloze_spans;
pub use error::{ErrorCode, Problem, Report};
#[cfg(not(target_arch = "wasm32"))]
pub use fs::{load_dir, load_path, scan_path, write_dir, write_dir_to};
pub use hash::{asset_hash, note_field_hashes, note_hash};
pub use help::{HelpTopic, help_topic, help_topics};
pub use html::ClozeSpan;
pub use ids::{check_id, check_tag};
pub use image::{ImageFormat, ImageInfo, image_info};
pub use lang::check_language;
pub use model::*;
pub use package::{
    MAX_FILE_BYTES, MAX_PACKAGE_BYTES, check_package, check_sizes, files_from_zip, parse_manifest,
    parse_note_file, read_package, validate_note, validate_package,
};
pub use schema::{DECK_SCHEMA, NOTES_SCHEMA};
pub use source::{AssetInfo, AssetSource, PackageAsset, ScannedPackage, scan_files, scan_zip};
pub use template::starter_deck;
pub use validate::is_asset_path;
pub use writer::{
    WriteOptions, files_to_zip, write_manifest, write_note_file, write_package, write_texts,
    write_zip, write_zip_to,
};
