//! Export (DECK_DESIGN §11 Source of truth): any stored deck as a package,
//! with every deck, note, cloze, and mask ID kept. `personal` only when the
//! learner chooses it.

use inza_deck as deck;

use crate::error::{Result, invalid};
use crate::model::{RecordStatus, deck_manifest};
use crate::store::Store;

/// Export options.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ExportOptions {
    #[serde(default)]
    pub include_personal: bool,
}

impl Store {
    /// The package model of a stored deck: live notes in new-card order in
    /// one note file, with the assets they name.
    pub fn export_package(&self, deck_id: &str) -> Result<deck::Package> {
        let d = self.deck(deck_id)?;
        let notes = self.deck_notes(deck_id, false)?;
        let mut assets = std::collections::BTreeMap::new();
        let mut missing = Vec::new();
        let mut list = Vec::new();
        for n in notes {
            if n.status != RecordStatus::Live {
                continue;
            }
            for (path, a) in &n.assets {
                if assets.contains_key(path) {
                    continue;
                }
                match self.get_media(&a.sha256)? {
                    Some(b) => {
                        assets.insert(path.clone(), b);
                    }
                    None => missing.push(path.clone()),
                }
            }
            list.push(n.note);
        }
        if !missing.is_empty() {
            return Err(invalid(format!(
                "media not on this device yet (download first): {}",
                missing.join(", ")
            )));
        }
        let file = deck_id.rsplit('/').next().unwrap_or("notes").to_string();
        let file = if deck::check_id(&file).is_ok() {
            file
        } else {
            "notes".into()
        };
        Ok(deck::Package {
            manifest: deck_manifest(&d),
            note_files: vec![deck::NoteFile {
                path: format!("notes/{file}.yaml"),
                notes: list,
            }],
            assets,
        })
    }

    /// Export as package files (a directory's contents).
    pub fn export_files(&self, deck_id: &str, opts: &ExportOptions) -> Result<deck::Files> {
        let p = self.export_package(deck_id)?;
        Ok(deck::write_package(
            &p,
            &deck::WriteOptions {
                include_personal: opts.include_personal,
            },
        ))
    }

    /// Export as a ZIP file.
    pub fn export_zip(&self, deck_id: &str, opts: &ExportOptions) -> Result<Vec<u8>> {
        Ok(deck::files_to_zip(&self.export_files(deck_id, opts)?))
    }
}
