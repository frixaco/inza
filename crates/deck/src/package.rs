//! Reading a package from in-memory files.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Cursor, Read, Seek, SeekFrom};

use crate::decode::{Decoder, Locator, NOTE_FILE_FIELDS, index};
use crate::error::{ErrorCode, Problem, Report};
use crate::image::ImageInfo;
use crate::model::*;
use crate::source::{AssetInfo, AssetSource, InfoBuilder, PackageAsset, ScannedPackage};
use crate::validate;
use crate::yaml::{self, NodeKind};

pub(crate) fn hidden(path: &str) -> bool {
    path.starts_with("__MACOSX/") || path.split('/').any(|s| s.starts_with('.'))
}

/// Finds the package root among the file paths of a package: `deck.yaml`
/// at the top, or inside exactly one top-level directory.
pub(crate) fn root(paths: &BTreeSet<&str>) -> Result<String, Box<Problem>> {
    if paths.contains("deck.yaml") {
        return Ok(String::new());
    }
    let tops: BTreeSet<&str> = paths
        .iter()
        .filter(|p| !hidden(p))
        .map(|p| p.split('/').next().unwrap_or(""))
        .collect();
    let all_in_dirs = paths.iter().filter(|p| !hidden(p)).all(|p| p.contains('/'));
    if tops.len() == 1 && all_in_dirs {
        let top = tops.iter().next().copied().unwrap_or_default();
        if paths.contains(format!("{top}/deck.yaml").as_str()) {
            return Ok(format!("{top}/"));
        }
    }
    let message = if tops.len() > 1 && paths.iter().any(|k| k.ends_with("/deck.yaml")) {
        "`deck.yaml` must be at the package root, or inside exactly one top-level directory. This package has several top-level entries.".to_string()
    } else {
        "The package has no `deck.yaml`. Every deck needs one at its root.".to_string()
    };
    Err(Box::new(
        Problem::new(ErrorCode::PackageMissingDeckYaml, message)
            .file("deck.yaml")
            .fix("format: open-deck\nid: author/deck-name\ntitle: Deck title"),
    ))
}

/// The largest file a package may hold: the largest media file that sync
/// accepts (SYNC_DESIGN §10).
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

/// The largest total size of an unpacked package.
pub const MAX_PACKAGE_BYTES: u64 = 1024 * 1024 * 1024;

/// Unpacks a ZIP archive into package files. Directory entries are skipped.
///
/// Sizes are checked as the entries decompress, not only from the sizes
/// the archive claims, so a small archive cannot unpack into a large one.
pub fn files_from_zip(bytes: &[u8]) -> Result<Files, Report> {
    let mut files = Files::new();
    walk_zip(
        Cursor::new(bytes),
        |_| true,
        |name, _, data| {
            if let ZipData::Bytes(b) = data {
                files.insert(name.to_string(), b);
            }
        },
    )?;
    Ok(files)
}

/// What [`walk_zip`] read of one entry.
pub(crate) enum ZipData {
    /// The whole entry.
    Bytes(Vec<u8>),
    /// Streamed: what it is, without its bytes.
    Info(AssetInfo),
}

/// The problem of a file over the size limits (§1); `limit` is what was
/// left for it.
pub(crate) fn too_large_problem(name: &str, limit: u64) -> Problem {
    let message = if limit < MAX_FILE_BYTES {
        format!(
            "The package is larger than {} MiB. Split the deck into smaller decks.",
            MAX_PACKAGE_BYTES >> 20
        )
    } else {
        format!(
            "`{name}` is larger than {} MiB. Make the file smaller.",
            MAX_FILE_BYTES >> 20
        )
    };
    Problem::new(ErrorCode::PackageTooLarge, message).file(name)
}

fn too_large(name: &str, limit: u64) -> Report {
    Report {
        problems: vec![too_large_problem(name, limit)],
    }
}

/// What is left of the size limits after `total` bytes.
pub(crate) fn size_limit(total: u64) -> u64 {
    MAX_FILE_BYTES.min(MAX_PACKAGE_BYTES.saturating_sub(total))
}

/// The size limits of a ZIP ([`MAX_FILE_BYTES`], [`MAX_PACKAGE_BYTES`])
/// for package files given as `(path, size)`, in path order: the problem
/// of the first file past them.
pub fn check_sizes<'a>(files: impl Iterator<Item = (&'a str, u64)>) -> Result<(), Report> {
    let mut total = 0u64;
    for (name, size) in files {
        let limit = size_limit(total);
        if size > limit {
            return Err(too_large(name, limit));
        }
        total += size;
    }
    Ok(())
}

/// Reads every file entry of a ZIP with the checks of [`files_from_zip`].
/// `keep(name)` says which entries to hold in memory; the others stream
/// through for their [`AssetInfo`]. `visit(name, index, data)` gets each
/// entry that was read.
pub(crate) fn walk_zip<R: Read + Seek>(
    mut reader: R,
    keep: impl Fn(&str) -> bool,
    mut visit: impl FnMut(&str, usize, ZipData),
) -> Result<(), Report> {
    let fail = |e: String| Report {
        problems: vec![Problem::new(
            ErrorCode::PackageZipInvalid,
            format!("The ZIP file cannot be read: {e}."),
        )],
    };
    let directory = central_directory(&mut reader);
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| fail(e.to_string()))?;
    let mut problems = Vec::new();
    // The zip crate keeps one of two entries with the same name and drops
    // the other with no word, so which file is imported is unclear.
    if let Some((count, dups)) = directory
        && count > archive.len()
    {
        // An entry with no name gets its own problem below.
        for name in dups.into_iter().filter(|n| !n.is_empty()) {
            problems.push(
                Problem::new(
                    ErrorCode::PackageZipLayout,
                    format!("The ZIP has two entries named `{name}`. Keep one of them."),
                )
                .file(&name),
            );
        }
    }
    let mut total: u64 = 0;
    let mut buf = vec![0; crate::source::CHUNK];
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| fail(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let name = match entry.name() {
            Ok(n) => n.to_string(),
            Err(e) => return Err(fail(e.to_string())),
        };
        if name.is_empty() {
            problems.push(Problem::new(
                ErrorCode::PackageZipInvalid,
                "The ZIP has an entry with no name. Pack the folder again.",
            ));
            continue;
        }
        if name.contains('\\') || name.starts_with('/') || name.split('/').any(|s| s == "..") {
            problems.push(
                Problem::new(
                    ErrorCode::PackageZipLayout,
                    format!("The ZIP entry `{name}` has an unsafe path."),
                )
                .file(&name),
            );
            continue;
        }
        let limit = size_limit(total);
        if entry.size() > limit {
            return Err(too_large(&name, limit));
        }
        // The size in the archive can lie; the read stops past the limit.
        let mut r = (&mut entry).take(limit + 1);
        let read = if keep(&name) {
            let mut b = Vec::new();
            r.read_to_end(&mut b).map(|_| ZipData::Bytes(b))
        } else {
            let mut info = InfoBuilder::new();
            loop {
                match r.read(&mut buf) {
                    Ok(0) => break Ok(ZipData::Info(info.finish())),
                    Ok(n) => info.update(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => break Err(e),
                }
            }
        };
        let data = match read {
            Ok(d) => d,
            Err(e) => {
                problems.push(
                    Problem::new(
                        ErrorCode::PackageUnreadable,
                        format!("`{name}` cannot be read from the ZIP: {e}."),
                    )
                    .file(&name),
                );
                continue;
            }
        };
        let size = match &data {
            ZipData::Bytes(b) => b.len() as u64,
            ZipData::Info(i) => i.size,
        };
        if size > limit {
            return Err(too_large(&name, limit));
        }
        total += size;
        visit(&name, i, data);
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Report { problems })
    }
}

/// Scans a ZIP ([`crate::scan_zip`], [`crate::scan_path`]): text files in
/// memory, assets as `source(entry index)`.
pub(crate) fn scan_zip_with<R: Read + Seek>(
    mut reader: R,
    source: impl Fn(usize) -> AssetSource,
) -> Result<ScannedPackage, Report> {
    let names: Vec<String> = {
        let archive = zip::ZipArchive::new(&mut reader).map_err(|e| Report {
            problems: vec![Problem::new(
                ErrorCode::PackageZipInvalid,
                format!("The ZIP file cannot be read: {e}."),
            )],
        })?;
        archive
            .file_names()
            .filter_map(|n| n.ok())
            .filter(|n| !n.ends_with('/'))
            .map(|n| n.into_owned())
            .collect()
    };
    reader.seek(SeekFrom::Start(0)).map_err(|e| Report {
        problems: vec![Problem::new(
            ErrorCode::PackageZipInvalid,
            format!("The ZIP file cannot be read: {e}."),
        )],
    })?;
    let mut listing = match Listing::new(names.iter().map(String::as_str)) {
        Ok(l) => l,
        // Without a root, report the problems of the archive itself first.
        Err(r) => {
            walk_zip(reader, |_| false, |_, _, _| {})?;
            return Err(r);
        }
    };
    let mut texts = BTreeMap::new();
    let mut assets = BTreeMap::new();
    let keep = |name: &str| matches!(listing.peek(name), Some(Class::Text));
    let mut classes = Vec::new();
    walk_zip(reader, keep, |name, index, data| {
        classes.push((name.to_string(), index, data));
    })?;
    for (name, index, data) in classes {
        match (listing.class(&name), data) {
            (Some((rel, Class::Text)), ZipData::Bytes(b)) => {
                texts.insert(rel, b);
            }
            (Some((rel, Class::Asset)), ZipData::Info(info)) => {
                assets.insert(
                    rel,
                    PackageAsset {
                        info,
                        source: source(index),
                    },
                );
            }
            _ => {}
        }
    }
    listing.finish(texts, assets)
}

/// The central directory: its entry count, and the names that two or more
/// entries have. `None` for a ZIP64 archive or an unreadable one.
fn central_directory<R: Read + Seek>(r: &mut R) -> Option<(usize, Vec<String>)> {
    let len = r.seek(SeekFrom::End(0)).ok()?;
    let tail_len = len.min(22 + u16::MAX as u64);
    let tail_at = len - tail_len;
    r.seek(SeekFrom::Start(tail_at)).ok()?;
    let mut b = vec![0; tail_len as usize];
    r.read_exact(&mut b).ok()?;
    let start = b.len().checked_sub(22)?;
    let at = (0..=start)
        .rev()
        .find(|&i| b[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])?;
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let count = u16_at(at + 10);
    let size = u32_at(at + 12);
    let offset = u32_at(at + 16);
    if count == u16::MAX || offset == u32::MAX {
        return None;
    }
    let end = tail_at + at as u64;
    let n = u64::from(size).min(end.saturating_sub(u64::from(offset)));
    let mut cd = vec![0; n as usize];
    r.seek(SeekFrom::Start(u64::from(offset))).ok()?;
    r.read_exact(&mut cd).ok()?;
    Some((count as usize, duplicate_names(&cd, count as usize)))
}

/// Names that two or more of the `count` central directory entries in
/// `b` have.
fn duplicate_names(b: &[u8], count: usize) -> Vec<String> {
    let mut at = 0;
    let mut seen = std::collections::BTreeMap::<Vec<u8>, usize>::new();
    for _ in 0..count {
        let Some(h) = b.get(at..at + 46) else { break };
        if h[..4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let u16_at = |i: usize| u16::from_le_bytes([h[i], h[i + 1]]) as usize;
        let (n, extra, comment) = (u16_at(28), u16_at(30), u16_at(32));
        let Some(name) = b.get(at + 46..at + 46 + n) else {
            break;
        };
        *seen.entry(name.to_vec()).or_default() += 1;
        at += 46 + n + extra + comment;
    }
    seen.into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(n, _)| String::from_utf8_lossy(&n).into_owned())
        .collect()
}

/// What a package read does with a file, by its path relative to the
/// package root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// `deck.yaml` and note files: read into memory.
    Text,
    /// Under `assets/`.
    Asset,
    /// Not read: hidden files and anything else.
    Other,
}

/// The files of a package being scanned: its root, and the problems of
/// paths that cannot be files.
pub(crate) struct Listing {
    prefix: String,
    problems: Vec<Problem>,
}

impl Listing {
    /// Finds the root among every file path of the package.
    pub(crate) fn new<'a>(paths: impl Iterator<Item = &'a str>) -> Result<Listing, Report> {
        let paths: BTreeSet<&str> = paths.collect();
        let prefix = root(&paths).map_err(|p| Report { problems: vec![*p] })?;
        Ok(Listing {
            prefix,
            problems: Vec::new(),
        })
    }

    /// The class of a file path, without recording a problem.
    pub(crate) fn peek(&self, path: &str) -> Option<Class> {
        let rel = path.strip_prefix(self.prefix.as_str())?;
        if hidden(rel) {
            return Some(Class::Other);
        }
        if (rel.starts_with("notes/") || rel.starts_with("assets/")) && empty_segment(rel) {
            return None;
        }
        Some(if rel == "deck.yaml" || rel.starts_with("notes/") {
            Class::Text
        } else if rel.starts_with("assets/") {
            Class::Asset
        } else {
            Class::Other
        })
    }

    /// The path relative to the root and its class; `None` for a file
    /// outside the root, or one that cannot be a file (a problem).
    pub(crate) fn class(&mut self, path: &str) -> Option<(String, Class)> {
        let rel = path.strip_prefix(self.prefix.as_str())?;
        match self.peek(path) {
            None => {
                self.problems.push(empty_segment_problem(rel));
                None
            }
            Some(c) => Some((rel.to_string(), c)),
        }
    }

    /// Reads the text files and validates the package against the assets.
    pub(crate) fn finish(
        self,
        texts: BTreeMap<String, Vec<u8>>,
        assets: BTreeMap<String, PackageAsset>,
    ) -> Result<ScannedPackage, Report> {
        let mut problems = self.problems;
        problems.sort_by(|a, b| a.file.cmp(&b.file));
        let texts: BTreeMap<&str, &[u8]> = texts
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        let (manifest, note_files) = read_texts(&texts, AssetSet::Info(&assets), problems)?;
        Ok(ScannedPackage {
            package: Package {
                manifest,
                note_files,
                assets: BTreeMap::new(),
            },
            assets,
        })
    }
}

/// `a/` and `a//b` cannot be files in a directory or a ZIP (an entry
/// ending in `/` is a directory), so the package could not be written.
fn empty_segment(rel: &str) -> bool {
    rel.split('/').any(str::is_empty)
}

fn empty_segment_problem(rel: &str) -> Problem {
    Problem::new(
        ErrorCode::PackageUnreadable,
        format!("`{rel}` is not a file path: it has an empty segment."),
    )
    .file(rel)
}

/// Resolves semantic issues into problems with positions, dropping those that
/// a decode problem already explains.
fn finish(
    file: &str,
    note: Option<(&str, usize)>,
    loc: &Locator,
    decode: Vec<Problem>,
    semantic: Vec<validate::Issue>,
) -> Vec<Problem> {
    let mut out = Vec::new();
    for mut p in decode {
        p.file = Some(file.to_string());
        if let Some(f) = &p.field {
            p.field = Some(loc.display_path(f)).filter(|s| !s.is_empty());
        }
        out.push(p);
    }
    for i in semantic {
        if loc.is_suppressed(&i.path) {
            continue;
        }
        let mut p = Problem::new(i.code, i.message)
            .file(file)
            .field(loc.display_path(&i.path));
        if let Some(pos) = loc.position(&i.path, i.offset) {
            p = p.at(pos);
        }
        if let Some(f) = i.fix {
            p = p.fix(f);
        }
        out.push(p);
    }
    if let Some((id, idx)) = note {
        for p in &mut out {
            if !id.is_empty() {
                p.note_id = Some(id.to_string());
            }
            p.note_index = Some(idx);
        }
    }
    out.sort_by_key(|p| (p.line.unwrap_or(u32::MAX), p.column.unwrap_or(0)));
    out
}

fn utf8<'b>(path: &str, bytes: &'b [u8], problems: &mut Vec<Problem>) -> Option<&'b str> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s),
        Err(e) => {
            problems.push(
                Problem::new(
                    ErrorCode::PackageNotUtf8,
                    format!(
                        "`{path}` is not valid UTF-8 (byte {}). Save it as UTF-8.",
                        e.valid_up_to()
                    ),
                )
                .file(path),
            );
            None
        }
    }
}

/// Parses `deck.yaml` text.
pub fn parse_manifest(text: &str) -> Result<Manifest, Vec<Problem>> {
    let (root, mut problems) = yaml::parse("deck.yaml", text);
    let mut loc = Locator::default();
    let mut manifest = None;
    match root {
        Some(root) => {
            let mut d = Decoder::new(&mut loc);
            manifest = d.manifest(&root);
            let decode = std::mem::take(&mut d.problems);
            let semantic = manifest
                .as_ref()
                .map(validate::validate_manifest)
                .unwrap_or_default();
            problems.extend(finish("deck.yaml", None, &loc, decode, semantic));
        }
        None if problems.is_empty() => problems.push(
            Problem::new(ErrorCode::YamlEmptyDocument, "`deck.yaml` is empty.")
                .file("deck.yaml")
                .fix("format: open-deck\nid: author/deck-name\ntitle: Deck title"),
        ),
        None => {}
    }
    match manifest {
        Some(m) if problems.is_empty() => Ok(m),
        _ => Err(problems),
    }
}

/// `notes[2].answer` → note 2, field `answer`.
fn note_path(field: &str) -> Option<(usize, Option<String>)> {
    let rest = field.strip_prefix("notes[")?;
    let (index, rest) = rest.split_once(']')?;
    let field = rest.strip_prefix('.').unwrap_or(rest);
    Some((
        index.parse().ok()?,
        Some(field.to_string()).filter(|f| !f.is_empty()),
    ))
}

/// The `id` of a note as written, before decoding.
fn raw_note_id(item: &yaml::Node) -> Option<String> {
    let NodeKind::Map(entries) = &item.kind else {
        return None;
    };
    let (_, v) = entries.iter().find(|(k, _)| k.name == "id")?;
    match &v.kind {
        NodeKind::Scalar(yaml::Scalar::Str(s)) => Some(s.clone()),
        _ => v.raw.clone(),
    }
}

struct ParsedNote {
    note: Option<Note>,
    id_pos: Option<yaml::Pos>,
}

fn note_file(
    path: &str,
    text: &str,
    assets: Option<AssetSet>,
    problems: &mut Vec<Problem>,
) -> Vec<ParsedNote> {
    let (root, mut yaml_problems) = yaml::parse(path, text);
    let Some(root) = root else {
        problems.extend(yaml_problems);
        if !problems.iter().any(|p| p.file.as_deref() == Some(path)) {
            problems.push(
                Problem::new(
                    ErrorCode::YamlEmptyDocument,
                    "This note file is empty. A note file has one field, `notes`.",
                )
                .file(path)
                .fix("notes: []"),
            );
        }
        return Vec::new();
    };
    let mut file_loc = Locator::default();
    let mut d = Decoder::new(&mut file_loc);
    let mut out = Vec::new();
    let notes_node = d.fields(&root, "", NOTE_FILE_FIELDS, "a note file (it has one field, `notes`)").and_then(|f| {
        let n = f.get("notes");
        if n.is_none() {
            d.missing(&f, "", "notes", "notes:\n  - id: first-note\n    type: prompt_response\n    prompt: …\n    answer: …");
        }
        n
    });
    let items = notes_node.and_then(|n| d.list(n, "notes", "a list of notes"));
    // A YAML problem inside a note belongs to that note.
    for p in &mut yaml_problems {
        let Some((i, field)) = p.field.as_deref().and_then(note_path) else {
            continue;
        };
        p.note_id = items
            .and_then(|items| items.get(i))
            .and_then(raw_note_id)
            .filter(|id| !id.is_empty());
        p.note_index = Some(i);
        p.field = field;
    }
    problems.extend(yaml_problems);
    let file_problems = std::mem::take(&mut d.problems);
    problems.extend(finish(path, None, &file_loc, file_problems, Vec::new()));
    let Some(items) = items else { return out };
    for (i, item) in items.iter().enumerate() {
        let mut loc = Locator::default();
        let mut d = Decoder::new(&mut loc);
        let note = d.note(item);
        let decode = std::mem::take(&mut d.problems);
        let raw_id = raw_note_id(item);
        let semantic = note
            .as_ref()
            .map(|n| validate::validate_note(n, assets))
            .unwrap_or_default();
        let id_pos = loc.position("id", None).filter(|_| raw_id.is_some());
        let ps = finish(
            path,
            Some((raw_id.as_deref().unwrap_or(""), i)),
            &loc,
            decode,
            semantic,
        );
        problems.extend(ps.into_iter().map(|mut p| {
            if p.field.is_none() && p.line.is_none() {
                p.field = Some(index("notes", i));
            }
            p
        }));
        out.push(ParsedNote { note, id_pos });
    }
    out
}

/// Parses one note file (`notes: [...]`) on its own, with every check that
/// does not need the rest of the package (assets are not checked).
pub fn parse_note_file(path: &str, text: &str) -> Result<NoteFile, Vec<Problem>> {
    let mut problems = Vec::new();
    let parsed = note_file(path, text, None, &mut problems);
    let notes: Vec<Note> = parsed.into_iter().filter_map(|p| p.note).collect();
    if problems.is_empty() {
        Ok(NoteFile {
            path: path.to_string(),
            notes,
        })
    } else {
        Err(problems)
    }
}

/// Reads and validates a package. Returns the model, or every problem.
pub fn read_package(files: &Files) -> Result<Package, Report> {
    let mut listing = Listing::new(files.keys().map(String::as_str))?;
    let mut texts: BTreeMap<&str, &[u8]> = BTreeMap::new();
    let mut assets: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (path, bytes) in files {
        match listing.class(path) {
            Some((_, Class::Text)) => {
                let rel = &path[listing.prefix.len()..];
                texts.insert(rel, bytes);
            }
            Some((rel, Class::Asset)) => {
                assets.insert(rel, bytes.clone());
            }
            _ => {}
        }
    }
    let (manifest, note_files) = read_texts(&texts, AssetSet::Bytes(&assets), listing.problems)?;
    Ok(Package {
        manifest,
        note_files,
        assets,
    })
}

/// The package assets that notes are checked against.
#[derive(Clone, Copy)]
pub(crate) enum AssetSet<'a> {
    Bytes(&'a BTreeMap<String, Vec<u8>>),
    Info(&'a BTreeMap<String, PackageAsset>),
}

impl<'a> AssetSet<'a> {
    pub(crate) fn contains(self, path: &str) -> bool {
        match self {
            AssetSet::Bytes(m) => m.contains_key(path),
            AssetSet::Info(m) => m.contains_key(path),
        }
    }

    /// A path that differs from `path` only in case.
    pub(crate) fn near(self, path: &str) -> Option<&'a str> {
        match self {
            AssetSet::Bytes(m) => m.keys().find(|k| k.eq_ignore_ascii_case(path)),
            AssetSet::Info(m) => m.keys().find(|k| k.eq_ignore_ascii_case(path)),
        }
        .map(String::as_str)
    }

    /// The image header of an asset ([`crate::image_info`]).
    pub(crate) fn image(self, path: &str) -> Option<ImageInfo> {
        match self {
            AssetSet::Bytes(m) => m.get(path).and_then(|b| crate::image_info(b)),
            AssetSet::Info(m) => m.get(path).and_then(|a| a.info.image),
        }
    }
}

/// Reads `deck.yaml` and the note files (paths relative to the package
/// root), checking notes against `assets`, after the earlier `problems`.
fn read_texts(
    rel: &BTreeMap<&str, &[u8]>,
    assets: AssetSet,
    mut problems: Vec<Problem>,
) -> Result<(Manifest, Vec<NoteFile>), Report> {
    let manifest = match utf8(
        "deck.yaml",
        rel.get("deck.yaml").copied().unwrap_or_default(),
        &mut problems,
    ) {
        Some(text) => match parse_manifest(text) {
            Ok(m) => Some(m),
            Err(ps) => {
                problems.extend(ps);
                None
            }
        },
        None => None,
    };

    // §1: `notes/` holds one or more `.yaml` files. (A file with another
    // extension has its own problem below.)
    if !rel.keys().any(|k| k.starts_with("notes/")) {
        problems.push(no_note_file());
    }
    let mut note_files = Vec::new();
    let mut seen: HashMap<String, (String, Option<yaml::Pos>)> = HashMap::new();
    let mut next = HashMap::new();
    // BTreeMap order on &str is byte order, which for UTF-8 equals Unicode
    // code point order: the load order (§1).
    for (path, bytes) in rel.iter().filter(|(k, _)| k.starts_with("notes/")) {
        if !path.ends_with(".yaml") {
            let fix = path.strip_suffix(".yml").map(|stem| format!("{stem}.yaml"));
            let mut p = Problem::new(
                ErrorCode::PackageNoteFileExtension,
                format!("`{path}` is not a `.yaml` file. `notes/` holds only `.yaml` note files."),
            )
            .file(path);
            if let Some(f) = fix {
                p = p.fix(f);
            }
            problems.push(p);
            continue;
        }
        let Some(text) = utf8(path, bytes, &mut problems) else {
            continue;
        };
        let parsed = note_file(path, text, Some(assets), &mut problems);
        let mut notes = Vec::new();
        for (i, pn) in parsed.into_iter().enumerate() {
            let Some(note) = pn.note else { continue };
            if !note.id.is_empty() {
                if let Some((first_file, first_pos)) = seen.get(&note.id) {
                    let line = first_pos
                        .map(|p| format!(", line {}", p.line))
                        .unwrap_or_default();
                    let at = format!("{first_file}{line}");
                    let mut p = duplicate_note(&note.id, &at, &mut next, |id| {
                        seen.contains_key(id)
                    })
                    .file(path);
                    p.note_id = Some(note.id.clone());
                    p.note_index = Some(i);
                    if let Some(pos) = pn.id_pos {
                        p = p.at(pos);
                    }
                    problems.push(p);
                } else {
                    seen.insert(note.id.clone(), ((*path).to_string(), pn.id_pos));
                }
            }
            notes.push(note);
        }
        note_files.push(NoteFile {
            path: (*path).to_string(),
            notes,
        });
    }

    match manifest {
        Some(manifest) if problems.is_empty() => Ok((manifest, note_files)),
        _ => Err(Report { problems }),
    }
}

/// A package with no note file: §1 requires one, even for a deck with no
/// notes.
fn no_note_file() -> Problem {
    Problem::new(
        ErrorCode::PackageNoNoteFile,
        "The package has no note file. `notes/` holds one or more `.yaml` note files; a deck with no notes has one file with an empty list, such as `notes/notes.yaml`.",
    )
    // The folder, not a note file that does not exist (DECK: every
    // problem names its file path).
    .file("notes/")
    .fix("notes: []")
}

/// Validates a package and returns every problem (empty when valid).
pub fn check_package(files: &Files) -> Report {
    match read_package(files) {
        Ok(_) => Report::default(),
        Err(r) => r,
    }
}

/// Validates a model built in code (for example before export). Paths and
/// IDs are reported; there are no line numbers.
pub fn validate_package(package: &Package) -> Report {
    let mut problems = Vec::new();
    for i in validate::validate_manifest(&package.manifest) {
        let mut p = Problem::new(i.code, i.message)
            .file("deck.yaml")
            .field(i.path);
        p.fix = i.fix;
        problems.push(p);
    }
    if package.note_files.is_empty() {
        problems.push(no_note_file());
    }
    let mut seen: HashMap<&str, &str> = HashMap::new();
    let mut next = HashMap::new();
    for file in &package.note_files {
        if !file.path.starts_with("notes/") || !file.path.ends_with(".yaml") {
            problems.push(
                Problem::new(
                    ErrorCode::PackageNoteFileExtension,
                    format!(
                        "Note file path `{}` must be under `notes/` and end in `.yaml`.",
                        file.path
                    ),
                )
                .file(&file.path),
            );
        }
        for (idx, note) in file.notes.iter().enumerate() {
            let mut ps = validate_note(note, Some(&package.assets));
            if note.id.is_empty() {
                // `id.invalid` already.
            } else if let Some(first) = seen.get(note.id.as_str()) {
                ps.push(duplicate_note(&note.id, first, &mut next, |id| {
                    seen.contains_key(id)
                }));
            } else {
                seen.insert(&note.id, &file.path);
            }
            for mut p in ps {
                p.file = Some(file.path.clone());
                p.note_id = Some(note.id.clone()).filter(|s| !s.is_empty());
                p.note_index = Some(idx);
                problems.push(p);
            }
        }
    }
    Report { problems }
}

/// Validates one note built in code. With `assets`, asset presence and the
/// occlusion image are checked too.
pub fn validate_note(note: &Note, assets: Option<&BTreeMap<String, Vec<u8>>>) -> Vec<Problem> {
    validate::validate_note(note, assets.map(AssetSet::Bytes))
        .into_iter()
        .map(|i| {
            let mut p = Problem::new(i.code, i.message).field(i.path);
            p.fix = i.fix;
            p.note_id = Some(note.id.clone()).filter(|s| !s.is_empty());
            p
        })
        .collect()
}

/// `id.duplicate_note` for a note ID first used at `first`; the fix is the
/// ID with the first numeric suffix not `taken`. `next` holds the suffix
/// to try first for each ID: the taken IDs only grow, so each suffix is
/// tried once, and a package of many duplicates takes linear time.
fn duplicate_note(
    id: &str,
    first: &str,
    next: &mut HashMap<String, u64>,
    taken: impl Fn(&str) -> bool,
) -> Problem {
    let n = next.entry(id.to_string()).or_insert(2);
    while taken(&format!("{id}-{n}")) {
        *n += 1;
    }
    let free = format!("{id}-{n}");
    Problem::new(
        ErrorCode::IdDuplicateNote,
        format!(
            "Note ID `{id}` is already used in {first}. Note IDs must be unique within the deck; give this note a new ID."
        ),
    )
    .field("id")
    .fix(format!("id: {free}"))
}

#[cfg(test)]
mod duplicate_tests {
    use std::cell::Cell;
    use std::collections::{HashMap, HashSet};

    /// Many duplicates of one ID next to many taken suffixes: each suffix
    /// is tried once, not once per duplicate.
    #[test]
    fn many_duplicates_take_linear_time() {
        let taken: HashSet<String> = (2..1002).map(|n| format!("x-{n}")).collect();
        let calls = Cell::new(0);
        let mut next = HashMap::new();
        for _ in 0..1000 {
            let p = super::duplicate_note("x", "notes/a.yaml", &mut next, |id| {
                calls.set(calls.get() + 1);
                taken.contains(id)
            });
            assert_eq!(p.fix.as_deref(), Some("id: x-1002"));
        }
        assert!(calls.get() <= 2_000, "{} calls", calls.get());
    }
}
