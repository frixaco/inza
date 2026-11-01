//! Reading a package from in-memory files.

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read};

use crate::decode::{Decoder, Locator, NOTE_FILE_FIELDS, index};
use crate::error::{ErrorCode, Problem, Report};
use crate::model::*;
use crate::validate;
use crate::yaml::{self, NodeKind};

fn hidden(path: &str) -> bool {
    path.starts_with("__MACOSX/") || path.split('/').any(|s| s.starts_with('.'))
}

/// Finds the package root: `deck.yaml` at the top, or inside exactly one
/// top-level directory.
fn root(files: &Files) -> Result<String, Box<Problem>> {
    if files.contains_key("deck.yaml") {
        return Ok(String::new());
    }
    let tops: std::collections::BTreeSet<&str> = files
        .keys()
        .filter(|p| !hidden(p))
        .map(|p| p.split('/').next().unwrap_or(""))
        .collect();
    let all_in_dirs = files.keys().filter(|p| !hidden(p)).all(|p| p.contains('/'));
    if tops.len() == 1 && all_in_dirs {
        let top = tops.iter().next().copied().unwrap_or_default();
        if files.contains_key(&format!("{top}/deck.yaml")) {
            return Ok(format!("{top}/"));
        }
    }
    let message = if tops.len() > 1 && files.keys().any(|k| k.ends_with("/deck.yaml")) {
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
    let fail = |e: String| Report {
        problems: vec![Problem::new(
            ErrorCode::PackageZipInvalid,
            format!("The ZIP file cannot be read: {e}."),
        )],
    };
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| fail(e.to_string()))?;
    let mut files = Files::new();
    let mut problems = Vec::new();
    // The zip crate keeps one of two entries with the same name and drops
    // the other with no word, so which file is imported is unclear.
    if central_directory_entries(bytes).is_some_and(|n| n > archive.len()) {
        for name in duplicate_names(bytes) {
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
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| fail(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let name = match entry.name() {
            Ok(n) => n.to_string(),
            Err(e) => return Err(fail(e.to_string())),
        };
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
        let limit = MAX_FILE_BYTES.min(MAX_PACKAGE_BYTES - total);
        let too_large = || {
            let message = if limit < MAX_FILE_BYTES {
                format!(
                    "The package is larger than {} MiB unpacked.",
                    MAX_PACKAGE_BYTES >> 20
                )
            } else {
                format!(
                    "`{name}` is larger than {} MiB unpacked.",
                    MAX_FILE_BYTES >> 20
                )
            };
            Report {
                problems: vec![Problem::new(ErrorCode::PackageZipInvalid, message).file(&name)],
            }
        };
        if entry.size() > limit {
            return Err(too_large());
        }
        // The size in the archive can lie; the read stops past the limit.
        let mut buf = Vec::new();
        if let Err(e) = (&mut entry).take(limit + 1).read_to_end(&mut buf) {
            problems.push(
                Problem::new(
                    ErrorCode::PackageUnreadable,
                    format!("`{name}` cannot be read from the ZIP: {e}."),
                )
                .file(&name),
            );
            continue;
        }
        if buf.len() as u64 > limit {
            return Err(too_large());
        }
        total += buf.len() as u64;
        files.insert(name, buf);
    }
    if problems.is_empty() {
        Ok(files)
    } else {
        Err(Report { problems })
    }
}

/// The end of central directory record: `(entry count, central directory
/// offset)`. `None` for a ZIP64 archive or an unreadable one.
fn end_of_central_directory(b: &[u8]) -> Option<(usize, usize)> {
    let start = b.len().checked_sub(22)?;
    let low = start.saturating_sub(u16::MAX as usize);
    let at = (low..=start)
        .rev()
        .find(|&i| b[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])?;
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let count = u16_at(at + 10);
    let offset = u32::from_le_bytes(b[at + 16..at + 20].try_into().ok()?);
    (count != u16::MAX && offset != u32::MAX).then_some((count as usize, offset as usize))
}

fn central_directory_entries(b: &[u8]) -> Option<usize> {
    end_of_central_directory(b).map(|(n, _)| n)
}

/// Names that two or more central directory entries have.
fn duplicate_names(b: &[u8]) -> Vec<String> {
    let Some((count, mut at)) = end_of_central_directory(b) else {
        return Vec::new();
    };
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
    assets: Option<&BTreeMap<String, Vec<u8>>>,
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
    let mut problems = Vec::new();
    let prefix = match root(files) {
        Ok(p) => p,
        Err(p) => return Err(Report { problems: vec![*p] }),
    };
    let mut rel: BTreeMap<&str, &Vec<u8>> = files
        .iter()
        .filter_map(|(k, v)| k.strip_prefix(prefix.as_str()).map(|r| (r, v)))
        .filter(|(k, _)| !hidden(k))
        .collect();
    // `a/` and `a//b` cannot be files in a directory or a ZIP (an entry
    // ending in `/` is a directory), so the package could not be written.
    // Other files are not read, so they are ignored as before.
    rel.retain(|path, _| {
        let read = path.starts_with("notes/") || path.starts_with("assets/");
        let ok = !read || !path.split('/').any(str::is_empty);
        if !ok {
            problems.push(
                Problem::new(
                    ErrorCode::PackageUnreadable,
                    format!("`{path}` is not a file path: it has an empty segment."),
                )
                .file(path),
            );
        }
        ok
    });
    let assets: BTreeMap<String, Vec<u8>> = rel
        .iter()
        .filter(|(k, _)| k.starts_with("assets/"))
        .map(|(k, v)| ((*k).to_string(), (*v).clone()))
        .collect();

    let manifest = match utf8(
        "deck.yaml",
        rel.get("deck.yaml").map_or(&[][..], |v| v.as_slice()),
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
        let parsed = note_file(path, text, Some(&assets), &mut problems);
        let mut notes = Vec::new();
        for (i, pn) in parsed.into_iter().enumerate() {
            let Some(note) = pn.note else { continue };
            if !note.id.is_empty() {
                if let Some((first_file, first_pos)) = seen.get(&note.id) {
                    let line = first_pos
                        .map(|p| format!(", line {}", p.line))
                        .unwrap_or_default();
                    let mut p = Problem::new(
                        ErrorCode::IdDuplicateNote,
                        format!(
                            "Note ID `{}` is already used in {first_file}{line}. Note IDs must be unique within the deck; give this note a new ID.",
                            note.id
                        ),
                    )
                    .file(path)
                    .field("id");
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
        Some(manifest) if problems.is_empty() => Ok(Package {
            manifest,
            note_files,
            assets,
        }),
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
            if let Some(first) = seen.get(note.id.as_str()) {
                ps.push(
                    Problem::new(
                        ErrorCode::IdDuplicateNote,
                        format!("Note ID `{}` is already used in {first}. Note IDs must be unique within the deck.", note.id),
                    )
                    .field("id"),
                );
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
    validate::validate_note(note, assets)
        .into_iter()
        .map(|i| {
            let mut p = Problem::new(i.code, i.message).field(i.path);
            p.fix = i.fix;
            p.note_id = Some(note.id.clone()).filter(|s| !s.is_empty());
            p
        })
        .collect()
}
