//! One note given on the command line (`inza note add`, `inza note edit`),
//! whole or as `--set FIELD=VALUE` changes.
//!
//! The text is one note in the deck format (YAML or JSON, which is YAML), or
//! a note file (`notes: [...]`) with one note. It goes through the package
//! parser, so problems read as in `inza deck check`, with the lines and
//! columns of the text as given. A note without `id` is valid here: the
//! store generates one.

use std::io::Read;
use std::path::{Path, PathBuf};

use inza_core::deck::{self, ErrorCode, MAX_FILE_BYTES, Problem, Report};
use inza_core::{Assets, Store};
use serde_json::{Value, json};

use crate::error::{Error, Result};

/// Note text and where it came from.
pub struct Source {
    pub text: String,
    /// The file name, `<stdin>`, or `--note`, for problem locations.
    pub name: String,
    /// The directory that `assets/...` paths are relative to.
    pub dir: PathBuf,
}

impl Source {
    /// A file, `-` for stdin, or the inline text.
    pub fn read(
        file: Option<&Path>,
        inline: Option<String>,
        assets_dir: Option<PathBuf>,
    ) -> Result<Source> {
        let cwd = || PathBuf::from(".");
        let (text, name, dir) = match (file, inline) {
            (_, Some(t)) => (t, "--note".to_string(), cwd()),
            (Some(f), None) if f.as_os_str() == "-" => {
                let stdin = Path::new("<stdin>");
                let t = read_capped(std::io::stdin().lock(), stdin)?;
                (text(t, stdin)?, "<stdin>".to_string(), cwd())
            }
            (Some(f), None) => {
                let file = std::fs::File::open(f).map_err(|e| Error::io(f, e))?;
                let t = text(read_capped(file, f)?, f)?;
                let dir = f
                    .parent()
                    .filter(|d| !d.as_os_str().is_empty())
                    .map_or_else(cwd, Path::to_path_buf);
                (t, f.display().to_string(), dir)
            }
            (None, None) => {
                return Err(Error::usage(
                    "give the note as a FILE, `-` for stdin, or --note '<YAML or JSON>'",
                ));
            }
        };
        Ok(Source {
            text,
            name,
            dir: assets_dir.unwrap_or(dir),
        })
    }

    /// Parses the note. Without `id`, the note's ID is empty.
    pub fn parse(&self) -> Result<deck::Note> {
        if self.text.trim().is_empty() {
            return Err(Error::usage(format!("{}: the note is empty", self.name)));
        }
        let wrapped = Wrapped::new(&self.text, false);
        let parsed = match wrapped.parse() {
            Err(problems) if problems.iter().any(is_missing_id) => {
                Wrapped::new(&self.text, true).parse()
            }
            other => other,
        };
        let (mut notes, injected) = parsed.map_err(|problems| {
            Error::from(Report {
                problems: problems.into_iter().map(|p| self.locate(p)).collect(),
            })
        })?;
        if notes.len() != 1 {
            return Err(Error::usage(format!(
                "{}: expected one note, found {}; import a deck package with `inza deck import`",
                self.name,
                notes.len()
            )));
        }
        let mut note = notes.remove(0);
        if injected {
            note.id.clear();
        }
        Ok(note)
    }

    /// Moves a problem from the wrapped text back to the text as given.
    fn locate(&self, mut p: Problem) -> Problem {
        p.file = Some(self.name.clone());
        p.note_index = None;
        if p.note_id.as_deref() == Some(PLACEHOLDER_ID) {
            p.note_id = None;
        }
        p
    }

    /// Stores the media files the note names and returns their asset map.
    /// A path that is not a file in [`Source::dir`] must already be an
    /// asset of the deck (the store then reuses it).
    pub fn assets(&self, s: &mut Store, deck_id: &str, note: &deck::Note) -> Result<Assets> {
        let mut out = Assets::new();
        for src in inza_core::ops::note_media_srcs(note) {
            let path = self.dir.join(&src);
            // A pipe or device would block the read, or never end.
            if std::fs::metadata(&path).is_ok_and(|m| !m.is_file()) {
                return Err(Error::usage(format!(
                    "{}: not a regular file",
                    path.display()
                )));
            }
            // As in a package: a link must not bring a file from outside
            // the folder (a private key) into the account.
            if let (Ok(file), Ok(dir)) = (path.canonicalize(), self.dir.canonicalize())
                && !file.starts_with(&dir)
            {
                return Err(Error::usage(format!(
                    "{}: a link to a file outside {}; copy the file into it",
                    path.display(),
                    self.dir.display()
                )));
            }
            match deck::PackageAsset::from_file(&path) {
                Ok(a) => {
                    out.insert(src, s.add_asset(&a)?);
                }
                Err(e) if e.kind() == std::io::ErrorKind::FileTooLarge => {
                    return Err(too_large(&path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if s.asset_blob(deck_id, &src)?.is_none() {
                        return Err(Error::usage(format!(
                            "{}: no such file, and deck {deck_id} has no asset `{src}`; pass --assets-dir DIR (the folder that holds `assets/`)",
                            path.display()
                        )));
                    }
                }
                Err(e) => return Err(Error::io(&path, e)),
            }
        }
        Ok(out)
    }
}

/// The bytes of a note file, at most the size of a package file:
/// `/dev/zero` or an endless pipe never fills the memory.
fn read_capped(r: impl Read, path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    r.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::io(path, e))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(too_large(path));
    }
    Ok(bytes)
}

fn too_large(path: &Path) -> Error {
    Error::usage(format!(
        "{} is larger than {} MiB",
        path.display(),
        MAX_FILE_BYTES >> 20
    ))
}

fn text(bytes: Vec<u8>, path: &Path) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| Error::io(path, "stream did not contain valid UTF-8"))
}

/// Stands in for a missing `id` while parsing.
const PLACEHOLDER_ID: &str = "inza-cli-missing-id";

fn is_missing_id(p: &Problem) -> bool {
    p.code == ErrorCode::FieldMissing && p.field.as_deref() == Some("id")
}

fn start_marker_removed(text: &str) -> String {
    let mut out = Vec::new();
    let mut seen_content = false;
    for l in text.lines() {
        let t = l.trim();
        if !seen_content && (t == "---" || t.starts_with("--- ")) {
            out.push("");
            seen_content = true;
            continue;
        }
        if !t.is_empty() && !t.starts_with('#') {
            seen_content = true;
        }
        out.push(l);
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// True when the top-level mapping has a `notes` key: `notes:` in block
/// form, or `{notes: ...}` / `{"notes": ...}` with any spacing.
fn is_note_file(text: &str) -> bool {
    let content: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let t = content.trim_start();
    let key = |s: &str| {
        let s = s.trim_start();
        s.strip_prefix("\"notes\"")
            .or_else(|| s.strip_prefix("'notes'"))
            .or_else(|| s.strip_prefix("notes"))
            .is_some_and(|r| r.trim_start().starts_with(':'))
    };
    match t.strip_prefix('{') {
        Some(rest) => key(rest),
        None => key(t) && t.starts_with("notes"),
    }
}

/// The text as a note file, and how its positions map back.
struct Wrapped {
    text: String,
    /// The text is already a note file.
    is_file: bool,
    injected: bool,
    /// Lines added before the text.
    lines_before: u32,
    /// Characters added before each line.
    indent: u32,
    /// `(line, column, width)`: text inserted into a line of the original.
    inserted: Option<(u32, u32, u32)>,
}

impl Wrapped {
    fn new(text: &str, inject_id: bool) -> Wrapped {
        // A `---` document start becomes an empty line, so lines keep
        // their numbers.
        let text = &start_marker_removed(text);
        let first = text
            .lines()
            .enumerate()
            .find(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
        if is_note_file(text) {
            return Wrapped {
                text: text.to_string(),
                is_file: true,
                injected: false,
                lines_before: 0,
                indent: 0,
                inserted: None,
            };
        }
        let id_entry = format!("id: \"{PLACEHOLDER_ID}\"");
        let flow = first.filter(|(_, l)| l.trim_start().starts_with('{'));
        let mut out = String::from("notes:\n");
        let mut lines_before = 1;
        let mut inserted = None;
        if inject_id && flow.is_none() {
            out.push_str(&format!("  - {id_entry}\n"));
            lines_before = 2;
        }
        for (i, line) in text.lines().enumerate() {
            out.push_str(if i == 0 && !(inject_id && flow.is_none()) {
                "  - "
            } else {
                "    "
            });
            match flow {
                Some((k, _)) if inject_id && i == k => {
                    let brace = line.find('{').expect("a flow mapping line has `{`");
                    let insert = format!("{id_entry}, ");
                    out.push_str(&line[..=brace]);
                    out.push_str(&insert);
                    out.push_str(&line[brace + 1..]);
                    let col = line[..=brace].chars().count() as u32 + 1;
                    inserted = Some((i as u32 + 1, col, insert.chars().count() as u32));
                }
                _ => out.push_str(line),
            }
            out.push('\n');
        }
        Wrapped {
            text: out,
            is_file: false,
            injected: inject_id,
            lines_before,
            indent: 4,
            inserted,
        }
    }

    /// The notes, and whether the ID was injected; or the problems at the
    /// positions of the original text.
    fn parse(&self) -> std::result::Result<(Vec<deck::Note>, bool), Vec<Problem>> {
        match deck::parse_note_file("note", &self.text) {
            Ok(f) => Ok((f.notes, self.injected)),
            Err(problems) => Err(problems.into_iter().map(|p| self.unshift(p)).collect()),
        }
    }

    fn unshift(&self, mut p: Problem) -> Problem {
        if self.is_file {
            return p;
        }
        match (p.line, p.column) {
            (Some(l), Some(c)) if l > self.lines_before => {
                let line = l - self.lines_before;
                let mut col = c.saturating_sub(self.indent).max(1);
                if let Some((il, ic, w)) = self.inserted
                    && il == line
                    && col >= ic
                {
                    col = col.saturating_sub(w).max(ic);
                }
                p.line = Some(line);
                p.column = Some(col);
            }
            (Some(_), _) => {
                p.line = None;
                p.column = None;
            }
            _ => {}
        }
        p
    }
}

/// Replaces top-level fields (`--set FIELD=VALUE`; an empty value removes
/// the field). VALUE is JSON when it parses as JSON, except a number, which
/// is text. The result goes through the deck parser like a note given as
/// text, so short forms work and problems read the same.
pub fn set_fields(note: &deck::Note, set: &[String]) -> Result<deck::Note> {
    let mut v = serde_json::to_value(note).expect("a note serializes");
    let obj = v.as_object_mut().expect("a note is an object");
    for kv in set {
        let (k, val) = kv
            .split_once('=')
            .filter(|(k, _)| !k.trim().is_empty())
            .ok_or_else(|| Error::usage(format!("--set {kv}: use FIELD=VALUE")))?;
        if k == "id" || k == "type" {
            return Err(Error::usage(format!(
                "--set cannot change `{k}`; give the whole note instead"
            )));
        }
        // No top-level note field is a number, so `answer=42` is text.
        let val = match serde_json::from_str(val) {
            Ok(Value::Number(_)) | Err(_) => Value::String(val.to_string()),
            Ok(v) => v,
        };
        if val.is_null() || val == json!("") {
            obj.remove(k);
        } else {
            obj.insert(k.to_string(), val);
        }
    }
    let mut n = Source {
        text: v.to_string(),
        name: "--set".into(),
        dir: ".".into(),
    }
    .parse()
    .map_err(|mut e| {
        // Positions would point into JSON the user never wrote.
        for p in &mut e.problems {
            p.line = None;
            p.column = None;
        }
        e
    })?;
    n.id.clone_from(&note.id);
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(text: &str) -> Source {
        Source {
            text: text.into(),
            name: "--note".into(),
            dir: ".".into(),
        }
    }

    fn problems(text: &str) -> Vec<Problem> {
        match src(text).parse() {
            Err(e) => e.problems,
            Ok(n) => panic!("parsed: {n:?}"),
        }
    }

    #[test]
    fn a_note_without_id_parses_with_an_empty_id() {
        // Mask IDs inside the note do not count as the note's ID.
        let n = src("{type: occlusion, image: {src: assets/k.png, alt: Knee}, masks: [{id: acl, answer: ACL, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}]}")
            .parse()
            .unwrap();
        assert_eq!(n.id, "");
        let n = src("type: prompt_response\nprompt: \"id: not the id\"\nanswer: B\n")
            .parse()
            .unwrap();
        assert_eq!(n.id, "");
        let n = src("# my note\ntype: cloze\ntext: |\n  A <span data-cloze=\"c1\">b</span>.\n")
            .parse()
            .unwrap();
        assert_eq!(n.id, "");
    }

    #[test]
    fn given_ids_and_json_and_note_files_are_kept() {
        assert_eq!(
            src("{id: ox, type: prompt_response, prompt: P, answer: A}")
                .parse()
                .unwrap()
                .id,
            "ox"
        );
        let json = "{\n  \"id\": \"ox\",\n  \"type\": \"prompt_response\",\n  \"prompt\": \"P\",\n  \"answer\": \"A\"\n}";
        assert_eq!(src(json).parse().unwrap().id, "ox");
        let file = "notes:\n  - {id: ox, type: prompt_response, prompt: P, answer: A}\n";
        assert_eq!(src(file).parse().unwrap().id, "ox");
    }

    #[test]
    fn problems_point_into_the_text_as_given() {
        // Line 3, column 1 of the block note, with and without an `id`.
        for (text, line) in [
            ("id: x\ntype: prompt_response\nanswr: A\nprompt: P\n", 3),
            ("type: prompt_response\nprompt: P\nanswr: A\n", 3),
        ] {
            let p = problems(text);
            let unknown = p
                .iter()
                .find(|p| p.code == ErrorCode::FieldUnknown)
                .expect("unknown field");
            assert_eq!(
                (unknown.line, unknown.column),
                (Some(line), Some(1)),
                "{text}"
            );
            assert_eq!(unknown.file.as_deref(), Some("--note"));
            assert_eq!(unknown.note_index, None);
        }
        // In a flow note without `id`, the column skips the inserted text.
        let p = problems("{type: prompt_response, prompt: P, answr: A}");
        let unknown = p
            .iter()
            .find(|p| p.code == ErrorCode::FieldUnknown)
            .expect("unknown field");
        assert_eq!((unknown.line, unknown.column), (Some(1), Some(36)));
    }

    #[test]
    fn document_starts_and_spaced_json_note_files_parse() {
        assert_eq!(
            src("---\nid: ox\ntype: prompt_response\nprompt: P\nanswer: A\n")
                .parse()
                .unwrap()
                .id,
            "ox"
        );
        let file = "{\n  \"notes\": [{\"id\": \"ox\", \"type\": \"prompt_response\", \"prompt\": \"P\", \"answer\": \"A\"}]\n}";
        assert_eq!(src(file).parse().unwrap().id, "ox");
        // Line numbers stay those of the text as given.
        let p = problems("---\ntype: prompt_response\nprompt: P\nanswr: A\n");
        let unknown = p
            .iter()
            .find(|p| p.code == ErrorCode::FieldUnknown)
            .expect("unknown field");
        assert_eq!(unknown.line, Some(4));
    }

    #[test]
    fn several_notes_are_refused() {
        let e = src("notes:\n  - {id: a, type: prompt_response, prompt: P, answer: A}\n  - {id: b, type: prompt_response, prompt: P, answer: A}\n")
            .parse()
            .unwrap_err();
        assert!(
            e.message.contains("expected one note, found 2"),
            "{}",
            e.message
        );
    }

    #[test]
    fn set_replaces_and_removes_fields() {
        let note = Source {
            text: "{id: ox, type: prompt_response, prompt: P, answer: A, hint: H}".into(),
            name: "test".into(),
            dir: ".".into(),
        }
        .parse()
        .unwrap();
        let n = set_fields(
            &note,
            &[
                "answer=O (8)".into(),
                "hint=".into(),
                "tags=[\"a\", \"b\"]".into(),
            ],
        )
        .unwrap();
        let v = serde_json::to_value(&n).unwrap();
        assert_eq!(v["answer"], json!([{"html": "O (8)"}]));
        assert!(v.get("hint").is_none());
        assert_eq!(v["tags"], json!(["a", "b"]));
        assert_eq!(n.id, "ox");
        assert!(set_fields(&note, &["id=x".into()]).is_err());
        // A number is text: no top-level field is a number.
        let n = set_fields(&note, &["answer=-2".into(), "prompt=42".into()]).unwrap();
        let v = serde_json::to_value(&n).unwrap();
        assert_eq!(
            (&v["answer"][0]["html"], &v["prompt"][0]["html"]),
            (&json!("-2"), &json!("42"))
        );
        for k in ["=x", " \t=x"] {
            assert_eq!(set_fields(&note, &[k.into()]).unwrap_err().kind, "usage");
        }
        // The result is validated like any note.
        let e = set_fields(&note, &["answer=<div class=\"x\">A</div>".into()]).unwrap_err();
        assert_eq!(e.kind, "deck");
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Any FIELD=VALUE gives a valid note or an error; the note's ID
        /// and type never change.
        #[test]
        fn set_never_changes_the_id_or_type(kvs in proptest::collection::vec(".{0,30}", 1..4)) {
            let n = Source {
                text: "{id: ox, type: prompt_response, prompt: P, answer: A}".into(),
                name: "test".into(),
                dir: ".".into(),
            }
            .parse()
            .unwrap();
            if let Ok(m) = set_fields(&n, &kvs) {
                prop_assert_eq!(&m.id, &n.id);
                prop_assert_eq!(m.note_type(), n.note_type());
            }
        }
    }

    fn unknown_at(text: &str) -> (Option<u32>, Option<u32>) {
        let e = Source {
            text: text.into(),
            name: "--note".into(),
            dir: ".".into(),
        }
        .parse()
        .unwrap_err();
        let p = e
            .problems
            .iter()
            .find(|p| p.code == ErrorCode::FieldUnknown)
            .unwrap_or_else(|| panic!("no unknown field in {:?}", e.problems));
        (p.line, p.column)
    }

    proptest! {
        /// A problem points at its line and column of the text as given,
        /// whatever comes before the note and whether it has an `id`.
        #[test]
        fn block_note_problems_keep_their_lines(
            lead in proptest::collection::vec(prop_oneof![Just(""), Just("# c"), Just("  ")], 0..4),
            start in any::<bool>(),
            with_id in any::<bool>(),
            at in 0usize..4,
        ) {
            let mut fields = vec!["type: prompt_response", "prompt: P", "answer: A"];
            if with_id {
                fields.insert(0, "id: x");
            }
            let at = at.min(fields.len());
            fields.insert(at, "zzz: q");
            let mut lines: Vec<&str> = lead.clone();
            if start {
                lines.push("---");
            }
            let first = lines.len();
            lines.extend(&fields);
            let text = lines.join("\n");
            prop_assert_eq!(
                unknown_at(&text),
                (Some((first + at + 1) as u32), Some(1)),
                "{}", text
            );
        }

        #[test]
        fn flow_note_problems_keep_their_columns(
            pad in " {0,3}",
            with_id in any::<bool>(),
            at in 0usize..3,
        ) {
            let mut fields = vec!["type: prompt_response", "prompt: P", "answer: A"];
            if with_id {
                fields.insert(0, "id: x");
            }
            let at = at.min(fields.len());
            fields.insert(at, "zzz: q");
            let text = format!("{pad}{{{}}}", fields.join(", "));
            let col = text.find("zzz").unwrap() as u32 + 1;
            prop_assert_eq!(unknown_at(&text), (Some(1), Some(col)), "{}", text);
        }

        #[test]
        fn multi_line_flow_note_problems_keep_their_positions(
            breaks in proptest::collection::vec(any::<bool>(), 4),
            with_id in any::<bool>(),
            at in 0usize..3,
        ) {
            let mut fields = vec!["type: prompt_response", "prompt: \"{P}\"", "answer: A"];
            if with_id {
                fields.insert(0, "id: x");
            }
            let at = at.min(fields.len());
            fields.insert(at, "zzz: q");
            let mut text = String::from("{");
            for (i, f) in fields.iter().enumerate() {
                if i > 0 {
                    text.push_str(if breaks[i - 1] { ",\n  " } else { ", " });
                }
                text.push_str(f);
            }
            text.push('}');
            let i = text.find("zzz").unwrap();
            let line = text[..i].matches('\n').count() as u32 + 1;
            let col = (i - text[..i].rfind('\n').map_or(0, |n| n + 1)) as u32 + 1;
            prop_assert_eq!(unknown_at(&text), (Some(line), Some(col)), "{}", text);
        }

        /// Any text parses to one note or problems; never a panic.
        #[test]
        fn any_text_is_a_note_or_problems(text in ".{0,80}") {
            let _ = Source { text, name: "--note".into(), dir: ".".into() }.parse();
        }
    }
}
