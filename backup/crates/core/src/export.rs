//! Export (DECK_DESIGN §11 Source of truth): any stored deck as a package,
//! with every deck, note, cloze, and mask ID kept. `personal` only when the
//! learner chooses it.
//!
//! [`Store::export_zip_to`] and [`Store::export_dir`] stream each media
//! blob from the store into the package, so a large deck is never whole in
//! memory. [`Store::export_package`], [`Store::export_files`], and
//! [`Store::export_zip`] build it in memory.

use std::collections::BTreeMap;
use std::io::{Seek, Write};

use inza_deck as deck;

use crate::error::{Error, Result, invalid};
use crate::model::{RecordStatus, deck_manifest};
use crate::store::Store;

/// Export options.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ExportOptions {
    #[serde(default)]
    pub include_personal: bool,
}

impl Store {
    /// The package model of a stored deck without asset bytes (live notes
    /// in new-card order in one note file), and the blob of each asset
    /// path. Fails when a blob is not on this device.
    fn export_model(&self, deck_id: &str) -> Result<(deck::Package, BTreeMap<String, String>)> {
        let d = self.deck(deck_id)?;
        let notes = self.deck_notes(deck_id, false)?;
        let mut assets = BTreeMap::new();
        let mut missing = Vec::new();
        let mut list = Vec::new();
        for n in notes {
            if n.status != RecordStatus::Live {
                continue;
            }
            // Only the note's own media: the asset map came from sync, and
            // an export writes its paths into a folder.
            let srcs = crate::ops::note_media_srcs(&n.note);
            for (path, a) in &n.assets {
                if assets.contains_key(path) || !srcs.contains(path) {
                    continue;
                }
                if self.has_media(&a.sha256)? {
                    assets.insert(path.clone(), a.sha256.clone());
                } else {
                    missing.push(path.clone());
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
        let package = deck::Package {
            manifest: deck_manifest(&d),
            note_files: vec![deck::NoteFile {
                path: format!("notes/{file}.yaml"),
                notes: list,
            }],
            assets: BTreeMap::new(),
        };
        Ok((package, assets))
    }

    /// The package model of a stored deck: live notes in new-card order in
    /// one note file, with the assets they name.
    pub fn export_package(&self, deck_id: &str) -> Result<deck::Package> {
        self.reading(|| {
            let (mut p, assets) = self.export_model(deck_id)?;
            for (path, sha) in assets {
                let bytes = self
                    .get_media(&sha)?
                    .ok_or_else(|| invalid(format!("media not on this device: {path}")))?;
                p.assets.insert(path, bytes);
            }
            Ok(p)
        })
    }

    /// Export as package files (a directory's contents).
    pub fn export_files(&self, deck_id: &str, opts: &ExportOptions) -> Result<deck::Files> {
        let p = self.export_package(deck_id)?;
        Ok(deck::write_package(&p, &write_options(opts)))
    }

    /// Export as a ZIP file in memory.
    pub fn export_zip(&self, deck_id: &str, opts: &ExportOptions) -> Result<Vec<u8>> {
        let mut w = std::io::Cursor::new(Vec::new());
        self.export_zip_to(deck_id, opts, &mut w)?;
        Ok(w.into_inner())
    }

    /// Writes the deck as a ZIP to `w`, streaming each media blob from the
    /// store. Returns the number of files in the package.
    pub fn export_zip_to<W: Write + Seek>(
        &self,
        deck_id: &str,
        opts: &ExportOptions,
        w: &mut W,
    ) -> Result<usize> {
        // One read transaction: the package is one state of the store.
        self.reading(|| {
            let (texts, assets) = self.export_parts(deck_id, opts)?;
            let paths: Vec<String> = assets.keys().cloned().collect();
            deck::write_zip_to(&mut *w, &texts, &paths, |path, out| {
                self.write_blob(&assets[path], out)
            })
            .map_err(Error::Io)?;
            Ok(texts.len() + paths.len())
        })
    }

    /// Writes the deck as package files into the directory `dir`,
    /// streaming each media blob from the store. Returns the number of
    /// files written.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn export_dir(
        &self,
        deck_id: &str,
        opts: &ExportOptions,
        dir: impl AsRef<std::path::Path>,
    ) -> Result<usize> {
        self.reading(|| {
            let (texts, assets) = self.export_parts(deck_id, opts)?;
            let paths: Vec<String> = assets.keys().cloned().collect();
            deck::write_dir_to(dir, &texts, &paths, |path, out| {
                self.write_blob(&assets[path], out)
            })
            .map_err(Error::Io)?;
            Ok(texts.len() + paths.len())
        })
    }

    /// The text files of the package and the blob of each asset path.
    fn export_parts(
        &self,
        deck_id: &str,
        opts: &ExportOptions,
    ) -> Result<(deck::Files, BTreeMap<String, String>)> {
        let (p, assets) = self.export_model(deck_id)?;
        Ok((deck::write_texts(&p, &write_options(opts)), assets))
    }

    /// One blob into a package file, as an I/O result for the writers.
    fn write_blob(&self, sha256: &str, out: &mut dyn Write) -> std::io::Result<()> {
        match self.read_media(sha256, out) {
            Ok(true) => Ok(()),
            Ok(false) => Err(std::io::Error::other(format!(
                "media {sha256} left this device during the export"
            ))),
            Err(Error::Io(e)) => Err(e),
            Err(e) => Err(std::io::Error::other(e.to_string())),
        }
    }
}

fn write_options(opts: &ExportOptions) -> deck::WriteOptions {
    deck::WriteOptions {
        include_personal: opts.include_personal,
    }
}
