//! Package reads that keep assets where they are.
//!
//! [`read_package`](crate::read_package) holds every file of a package in
//! memory. A scan ([`scan_files`], [`scan_zip`], and
//! [`scan_path`](crate::scan_path) for a folder or a ZIP file) reads and
//! validates the text files the same way, but reads each asset only once,
//! as a stream, for its size, SHA-256, and image header ([`AssetInfo`]).
//! The asset stays in its [`AssetSource`] (a file of the folder, an entry of
//! the ZIP), and [`PackageAsset::copy_to`] streams it again when it is
//! stored, checked against what the scan found.

use std::collections::BTreeMap;
use std::io::{self, Cursor, Read};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::error::Report;
use crate::image::{ImageInfo, image_info};
use crate::model::{Files, Package};

/// Chunk size of streamed reads.
pub(crate) const CHUNK: usize = 64 * 1024;

/// What a scan found out about an asset, without its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetInfo {
    pub size: u64,
    /// SHA-256 of the bytes, lowercase hex ([`asset_hash`](crate::asset_hash)).
    pub sha256: String,
    /// The image header ([`image_info`]), for an image.
    pub image: Option<ImageInfo>,
}

impl AssetInfo {
    pub fn of(bytes: &[u8]) -> AssetInfo {
        AssetInfo {
            size: bytes.len() as u64,
            sha256: crate::hash::asset_hash(bytes),
            image: image_info(bytes),
        }
    }
}

/// Builds an [`AssetInfo`] from the chunks of a stream. It keeps the bytes
/// only of a file that can be an image (its header says PNG, JPEG, GIF, or
/// WebP, or it is text that starts with `<`, which an SVG does), because
/// [`image_info`] needs the whole file; audio and video stream through.
pub(crate) struct InfoBuilder {
    hash: Sha256,
    size: u64,
    head: Head,
}

enum Head {
    /// Too few bytes yet to tell. The bytes before `checked` (after a
    /// BOM) are whitespace.
    Undecided { bytes: Vec<u8>, checked: usize },
    /// Can be an image: every byte so far.
    Keep(Vec<u8>),
    /// Not an image.
    Drop,
}

impl InfoBuilder {
    pub(crate) fn new() -> InfoBuilder {
        InfoBuilder {
            hash: Sha256::new(),
            size: 0,
            head: Head::Undecided {
                bytes: Vec::new(),
                checked: 0,
            },
        }
    }

    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    pub(crate) fn update(&mut self, chunk: &[u8]) {
        self.hash.update(chunk);
        self.size += chunk.len() as u64;
        match &mut self.head {
            Head::Keep(b) => b.extend_from_slice(chunk),
            Head::Undecided { bytes, checked } => {
                bytes.extend_from_slice(chunk);
                match could_be_image(bytes, checked) {
                    Some(true) => self.head = Head::Keep(std::mem::take(bytes)),
                    Some(false) => self.head = Head::Drop,
                    None => {}
                }
            }
            Head::Drop => {}
        }
    }

    pub(crate) fn finish(self) -> AssetInfo {
        let image = match &self.head {
            Head::Keep(b) | Head::Undecided { bytes: b, .. } => image_info(b),
            Head::Drop => None,
        };
        AssetInfo {
            size: self.size,
            sha256: hex(&self.hash.finalize()),
            image,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

const BOM: &[u8] = "\u{feff}".as_bytes();

/// Whether a file that starts with `head` can be one that [`image_info`]
/// reads; `None` while `head` is too short to tell. A file this says no to
/// has no image info. `checked` is how far `head` is known to be a BOM
/// and whitespace; it moves on, so each byte is looked at once.
fn could_be_image(head: &[u8], checked: &mut usize) -> Option<bool> {
    if head.len() < 12 {
        return None;
    }
    if *checked == 0
        && (head.starts_with(b"\x89PNG\r\n\x1a\n")
            || head.starts_with(&[0xFF, 0xD8])
            || head.starts_with(b"GIF87a")
            || head.starts_with(b"GIF89a")
            || (&head[0..4] == b"RIFF" && &head[8..12] == b"WEBP"))
    {
        return Some(true);
    }
    // An SVG: UTF-8 whose first character after a BOM and whitespace is
    // `<` (the rule of `image::svg`).
    if *checked == 0 && head.starts_with(BOM) {
        *checked = BOM.len();
    }
    let rest = &head[*checked..];
    let text = match std::str::from_utf8(rest) {
        Ok(t) => t,
        // A character cut at the end of the chunk.
        Err(e) if e.error_len().is_none() => {
            std::str::from_utf8(&rest[..e.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => return Some(false),
    };
    let ws = text.len() - text.trim_start().len();
    *checked += ws;
    text[ws..].chars().next().map(|c| c == '<')
}

/// Where the bytes of an asset are.
#[derive(Clone, PartialEq)]
pub enum AssetSource {
    /// In memory.
    Bytes(Arc<Vec<u8>>),
    /// Entry `index` of a ZIP archive in memory.
    ZipBytes { archive: Arc<Vec<u8>>, index: usize },
    /// A regular file (a link was resolved to its target in the package).
    #[cfg(not(target_arch = "wasm32"))]
    File(std::path::PathBuf),
    /// Entry `index` of a ZIP file.
    #[cfg(not(target_arch = "wasm32"))]
    ZipFile {
        archive: std::path::PathBuf,
        index: usize,
    },
}

impl std::fmt::Debug for AssetSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AssetSource::Bytes(b) => write!(f, "Bytes({} bytes)", b.len()),
            AssetSource::ZipBytes { archive, index } => {
                write!(f, "ZipBytes({} bytes, entry {index})", archive.len())
            }
            #[cfg(not(target_arch = "wasm32"))]
            AssetSource::File(p) => write!(f, "File({})", p.display()),
            #[cfg(not(target_arch = "wasm32"))]
            AssetSource::ZipFile { archive, index } => {
                write!(f, "ZipFile({}, entry {index})", archive.display())
            }
        }
    }
}

fn stream(mut r: impl Read, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
    let mut buf = vec![0; CHUNK];
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => sink(&buf[..n])?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn zip_entry(
    r: impl Read + io::Seek,
    index: usize,
    sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut archive = zip::ZipArchive::new(r).map_err(io::Error::other)?;
    let entry = archive.by_index(index).map_err(io::Error::other)?;
    stream(entry, sink)
}

impl AssetSource {
    /// Streams the bytes to `sink`, in chunks.
    pub fn read(&self, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        match self {
            AssetSource::Bytes(b) => sink(b),
            AssetSource::ZipBytes { archive, index } => {
                zip_entry(Cursor::new(archive.as_slice()), *index, sink)
            }
            #[cfg(not(target_arch = "wasm32"))]
            AssetSource::File(p) => stream(crate::fs::open_regular(p)?, sink),
            #[cfg(not(target_arch = "wasm32"))]
            AssetSource::ZipFile { archive, index } => zip_entry(
                io::BufReader::new(std::fs::File::open(archive)?),
                *index,
                sink,
            ),
        }
    }
}

/// An asset of a scanned package.
#[derive(Clone, Debug, PartialEq)]
pub struct PackageAsset {
    pub info: AssetInfo,
    pub source: AssetSource,
}

impl PackageAsset {
    pub fn from_bytes(bytes: Vec<u8>) -> PackageAsset {
        PackageAsset {
            info: AssetInfo::of(&bytes),
            source: AssetSource::Bytes(Arc::new(bytes)),
        }
    }

    /// A file as an asset: its info from one streamed read, its bytes left
    /// in the file. A link is resolved to its target. A file larger than
    /// [`MAX_FILE_BYTES`](crate::MAX_FILE_BYTES) fails with
    /// [`io::ErrorKind::FileTooLarge`].
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_file(path: &std::path::Path) -> io::Result<PackageAsset> {
        let path = std::fs::canonicalize(path)?;
        let file = crate::fs::open_regular(&path)?;
        let mut info = InfoBuilder::new();
        stream(file.take(crate::MAX_FILE_BYTES + 1), &mut |chunk| {
            info.update(chunk);
            Ok(())
        })?;
        if info.size() > crate::MAX_FILE_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        Ok(PackageAsset {
            info: info.finish(),
            source: AssetSource::File(path),
        })
    }

    /// Streams the asset to `sink`. Fails with `InvalidData` when the
    /// bytes are not the ones the scan read (the file changed since).
    pub fn copy_to(&self, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let mut hash = Sha256::new();
        let mut size = 0u64;
        let changed = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "the file changed after the package was read; prepare the import again",
            )
        };
        self.source.read(&mut |chunk| {
            size += chunk.len() as u64;
            if size > self.info.size {
                return Err(changed());
            }
            hash.update(chunk);
            sink(chunk)
        })?;
        if size != self.info.size || hex(&hash.finalize()) != self.info.sha256 {
            return Err(changed());
        }
        Ok(())
    }
}

/// A validated package whose assets stay in their sources.
#[derive(Clone, Debug, PartialEq)]
pub struct ScannedPackage {
    /// The manifest and note files. `assets` is empty: they are in
    /// [`ScannedPackage::assets`].
    pub package: Package,
    /// Files under `assets/`, keyed by package-relative path.
    pub assets: BTreeMap<String, PackageAsset>,
}

/// Scans in-memory package files, with the size limits of a ZIP
/// ([`MAX_FILE_BYTES`](crate::MAX_FILE_BYTES),
/// [`MAX_PACKAGE_BYTES`](crate::MAX_PACKAGE_BYTES)). The asset bytes move
/// into the result; nothing is copied.
pub fn scan_files(files: Files) -> Result<ScannedPackage, Report> {
    crate::package::check_sizes(files.iter().map(|(k, v)| (k.as_str(), v.len() as u64)))?;
    let paths: Vec<String> = files.keys().cloned().collect();
    let mut texts = BTreeMap::new();
    let mut assets = BTreeMap::new();
    let mut listing = crate::package::Listing::new(paths.iter().map(String::as_str))?;
    for (path, bytes) in files {
        match listing.class(&path) {
            Some((rel, crate::package::Class::Text)) => {
                texts.insert(rel, bytes);
            }
            Some((rel, crate::package::Class::Asset)) => {
                assets.insert(rel, PackageAsset::from_bytes(bytes));
            }
            _ => {}
        }
    }
    listing.finish(texts, assets)
}

/// Scans a ZIP archive in memory. Only the text files are unpacked; the
/// assets stay compressed in the archive.
pub fn scan_zip(bytes: Vec<u8>) -> Result<ScannedPackage, Report> {
    let archive = Arc::new(bytes);
    crate::package::scan_zip_with(Cursor::new(archive.as_slice()), |index| {
        AssetSource::ZipBytes {
            archive: archive.clone(),
            index,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil;

    /// Streamed in chunks of any size, a file gets the info of
    /// `AssetInfo::of` on its bytes; the image header too, also for files
    /// whose first bytes alone cannot tell (an SVG after whitespace, a BOM,
    /// or a non-ASCII space, a character cut between chunks).
    #[test]
    fn streamed_info_is_the_in_memory_info() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"></svg>"#;
        let mut files: Vec<Vec<u8>> = vec![
            testutil::png(30, 20, false),
            testutil::png(30, 20, true),
            testutil::gif(4, 3, 2),
            testutil::webp_vp8x(640, 480, false),
            testutil::jpeg(100, 50, Some(6)),
            svg.to_vec(),
            b"ID3\x03 an mp3".to_vec(),
            Vec::new(),
            b"<".to_vec(),
            b"RIFF".to_vec(),
        ];
        for prefix in [
            &b"   \n\t "[..],
            "\u{feff}".as_bytes(),
            "\u{3000}\u{a0}".as_bytes(),
        ] {
            let mut f = prefix.to_vec();
            f.extend_from_slice(svg);
            files.push(f);
        }
        // Long leading whitespace, and text that is not an SVG.
        let mut f = vec![b' '; 70_000];
        f.extend_from_slice(svg);
        files.push(f);
        files.push("ünïcödé <svg width=\"1\" height=\"1\">".as_bytes().to_vec());
        files.push(vec![0xFF, 0xFE, b'<']);
        for f in &files {
            let want = AssetInfo::of(f);
            for chunk in [1, 2, 3, 7, 11, 64 * 1024] {
                let mut b = InfoBuilder::new();
                for c in f.chunks(chunk) {
                    b.update(c);
                }
                assert_eq!(
                    b.finish(),
                    want,
                    "{:?} in chunks of {chunk}",
                    &f[..f.len().min(16)]
                );
            }
        }
    }
}
