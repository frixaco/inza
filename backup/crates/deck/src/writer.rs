//! Writing a model back to a package (export). Every ID is kept; the output
//! reads back to an equal model.

use std::io::{Cursor, Seek, Write};

use crate::model::*;
use crate::yaml::{Scalar, resolve_plain};

/// Export options.
#[derive(Clone, Debug, Default)]
pub struct WriteOptions {
    /// Include each note's `personal` field. Off by default: a learner
    /// chooses to export their own notes (§11 "Source of truth").
    pub include_personal: bool,
}

enum Y {
    Str(String),
    Int(i64),
    Bool(bool),
    Map(Vec<(&'static str, Y)>),
    Seq(Vec<Y>),
    /// A flow mapping or sequence written on one line.
    Flow(String),
}

fn printable(c: char) -> bool {
    !(c.is_control()
        || matches!(
            c,
            '\u{feff}' | '\u{2028}' | '\u{2029}' | '\u{fffe}' | '\u{ffff}'
        ))
}

fn plain_ok(s: &str, flow: bool) -> bool {
    let Some(first) = s.chars().next() else {
        return false;
    };
    if s.trim() != s || s.contains(['\n', '\t']) || !s.chars().all(printable) {
        return false;
    }
    if "-?:,[]{}#&*!|>'\"%@`".contains(first) || s.starts_with("...") {
        return false;
    }
    if s.contains(": ") || s.contains(" #") || s.ends_with(':') {
        return false;
    }
    if flow && s.contains([',', '[', ']', '{', '}', ':']) {
        return false;
    }
    matches!(resolve_plain(s), Scalar::Str(_))
}

fn double_quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if !printable(c) => {
                let n = c as u32;
                if n <= 0xFF {
                    out.push_str(&format!("\\x{n:02X}"));
                } else {
                    out.push_str(&format!("\\u{n:04X}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A literal block scalar header, when the string can be one.
fn literal_header(s: &str) -> Option<&'static str> {
    if !s.contains('\n')
        || s.contains('\r')
        || !s.chars().all(|c| c == '\n' || c == '\t' || printable(c))
    {
        return None;
    }
    let body = s.strip_suffix('\n').unwrap_or(s);
    if body.ends_with('\n') || body.is_empty() {
        return None;
    }
    let first = body.split('\n').find(|l| !l.is_empty())?;
    if first.starts_with([' ', '\t']) || s.starts_with('\n') {
        return None;
    }
    if body
        .split('\n')
        .any(|l| !l.is_empty() && l.trim().is_empty())
    {
        return None;
    }
    Some(if s.ends_with('\n') { "|" } else { "|-" })
}

fn num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn inline(y: &Y, flow: bool) -> Option<String> {
    match y {
        Y::Str(s) if plain_ok(s, flow) => Some(s.clone()),
        Y::Str(s) => Some(double_quoted(s)),
        Y::Int(i) => Some(i.to_string()),
        Y::Bool(b) => Some(b.to_string()),
        Y::Flow(f) => Some(f.clone()),
        Y::Seq(items) if items.is_empty() => Some("[]".into()),
        _ => None,
    }
}

/// Writes `value` after `prefix` (which ends a line's key part such as
/// `key:` or `-`), with nested content at `indent`.
fn value(out: &mut String, prefix: &str, v: &Y, indent: usize) {
    if let Y::Str(s) = v
        && !plain_ok(s, false)
        && let Some(h) = literal_header(s)
    {
        out.push_str(prefix);
        out.push(' ');
        out.push_str(h);
        out.push('\n');
        for line in s.strip_suffix('\n').unwrap_or(s).split('\n') {
            if !line.is_empty() {
                out.push_str(&" ".repeat(indent));
                out.push_str(line);
            }
            out.push('\n');
        }
        return;
    }
    if let Some(text) = inline(v, false) {
        out.push_str(prefix);
        out.push(' ');
        out.push_str(&text);
        out.push('\n');
        return;
    }
    match v {
        Y::Map(entries) => {
            out.push_str(prefix);
            out.push('\n');
            map(out, entries, indent);
        }
        Y::Seq(items) => {
            out.push_str(prefix);
            out.push('\n');
            seq(out, items, indent);
        }
        _ => unreachable!("scalars are inline"),
    }
}

fn map(out: &mut String, entries: &[(&str, Y)], indent: usize) {
    for (k, v) in entries {
        let prefix = format!("{}{k}:", " ".repeat(indent));
        value(out, &prefix, v, indent + 2);
    }
}

fn seq(out: &mut String, items: &[Y], indent: usize) {
    for item in items {
        match item {
            Y::Map(entries) if !entries.is_empty() => {
                let mut inner = String::new();
                map(&mut inner, entries, indent + 2);
                out.push_str(&" ".repeat(indent));
                out.push_str("- ");
                out.push_str(&inner[indent + 2..]);
            }
            other => {
                let prefix = format!("{}-", " ".repeat(indent));
                value(out, &prefix, other, indent + 2);
            }
        }
    }
}

fn media(m: &Media) -> Y {
    let mut e = vec![
        ("kind", Y::Str(m.kind.as_str().into())),
        ("src", Y::Str(m.src.clone())),
    ];
    if let Some(a) = &m.alt {
        e.push(("alt", Y::Str(a.clone())));
    }
    if let Some(l) = &m.label {
        e.push(("label", Y::Str(l.clone())));
    }
    if m.side != Side::Both {
        e.push(("side", Y::Str(m.side.as_str().into())));
    }
    Y::Map(e)
}

fn content(c: &Content) -> Y {
    if let [p] = c.as_slice()
        && let (Some(h), None, None, true) = (&p.html, &p.label, &p.language, p.media.is_empty())
    {
        return Y::Str(h.clone());
    }
    Y::Seq(
        c.iter()
            .map(|p| {
                let mut e = Vec::new();
                if let Some(l) = &p.label {
                    e.push(("label", Y::Str(l.clone())));
                }
                if let Some(h) = &p.html {
                    e.push(("html", Y::Str(h.clone())));
                }
                if let Some(l) = &p.language {
                    e.push(("language", Y::Str(l.clone())));
                }
                if !p.media.is_empty() {
                    e.push(("media", Y::Seq(p.media.iter().map(media).collect())));
                }
                Y::Map(e)
            })
            .collect(),
    )
}

fn shape(s: &Shape) -> Y {
    Y::Flow(match s {
        Shape::Rect { x, y, w, h } | Shape::Ellipse { x, y, w, h } => {
            let kind = if matches!(s, Shape::Rect { .. }) {
                "rect"
            } else {
                "ellipse"
            };
            format!(
                "{{kind: {kind}, x: {}, y: {}, w: {}, h: {}}}",
                num(*x),
                num(*y),
                num(*w),
                num(*h)
            )
        }
        Shape::Polygon { points } => {
            let pts: Vec<String> = points
                .iter()
                .map(|[x, y]| format!("[{}, {}]", num(*x), num(*y)))
                .collect();
            format!("{{kind: polygon, points: [{}]}}", pts.join(", "))
        }
    })
}

fn note(n: &Note, opts: &WriteOptions) -> Y {
    let mut e = vec![
        ("id", Y::Str(n.id.clone())),
        ("type", Y::Str(n.note_type().as_str().into())),
    ];
    if !n.tags.is_empty() {
        if n.tags.iter().all(|t| plain_ok(t, true)) {
            e.push(("tags", Y::Flow(format!("[{}]", n.tags.join(", ")))));
        } else {
            e.push((
                "tags",
                Y::Seq(n.tags.iter().map(|t| Y::Str(t.clone())).collect()),
            ));
        }
    }
    if let Some(l) = &n.language {
        e.push(("language", Y::Str(l.clone())));
    }
    match &n.body {
        NoteBody::PromptResponse(pr) => {
            e.push(("prompt", content(&pr.prompt)));
            if let Some(h) = &pr.hint {
                e.push(("hint", content(h)));
            }
            e.push(("answer", content(&pr.answer)));
            if let Some(t) = &pr.typed {
                e.push(("typed", Y::Str(t.clone())));
            }
            if let Some(r) = &pr.reverse {
                e.push(("reverse", content(r)));
            }
        }
        NoteBody::Cloze(c) => {
            if c.typed {
                e.push(("typed", Y::Bool(true)));
            }
            e.push(("text", content(&c.text)));
            if let Some(x) = &c.extra {
                e.push(("extra", content(x)));
            }
        }
        NoteBody::Occlusion(o) => {
            if let Some(p) = &o.prompt {
                e.push(("prompt", content(p)));
            }
            e.push((
                "image",
                Y::Map(vec![
                    ("src", Y::Str(o.image.src.clone())),
                    ("alt", Y::Str(o.image.alt.clone())),
                ]),
            ));
            if o.hide != Hide::All {
                e.push(("hide", Y::Str(o.hide.as_str().into())));
            }
            e.push((
                "masks",
                Y::Seq(
                    o.masks
                        .iter()
                        .map(|m| {
                            Y::Map(vec![
                                ("id", Y::Str(m.id.clone())),
                                ("answer", content(&m.answer)),
                                ("shapes", Y::Seq(m.shapes.iter().map(shape).collect())),
                            ])
                        })
                        .collect(),
                ),
            ));
            if let Some(x) = &o.extra {
                e.push(("extra", content(x)));
            }
        }
    }
    if !n.media.is_empty() {
        e.push(("media", Y::Seq(n.media.iter().map(media).collect())));
    }
    if opts.include_personal
        && let Some(p) = &n.personal
    {
        e.push(("personal", content(p)));
    }
    Y::Map(e)
}

/// `deck.yaml` text.
pub fn write_manifest(m: &Manifest) -> String {
    let mut e = vec![
        ("format", Y::Str("open-deck".into())),
        ("format_version", Y::Int(i64::from(m.format_version))),
        ("id", Y::Str(m.id.clone())),
        ("title", Y::Str(m.title.clone())),
    ];
    if let Some(d) = &m.description {
        e.push(("description", Y::Str(d.clone())));
    }
    if let Some(l) = &m.language {
        e.push(("language", Y::Str(l.clone())));
    }
    if let Some(l) = &m.license {
        e.push(("license", Y::Str(l.clone())));
    }
    let mut out = String::new();
    map(&mut out, &e, 0);
    out
}

/// One note file's text.
pub fn write_note_file(notes: &[Note], opts: &WriteOptions) -> String {
    if notes.is_empty() {
        return "notes: []\n".into();
    }
    let mut out = String::from("notes:\n");
    for (i, n) in notes.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        seq(&mut out, std::slice::from_ref(&note(n, opts)), 2);
    }
    out
}

/// Writes a whole package: `deck.yaml`, every note file, and every asset.
pub fn write_package(p: &Package, opts: &WriteOptions) -> Files {
    let mut files = write_texts(p, opts);
    for (path, bytes) in &p.assets {
        files.insert(path.clone(), bytes.clone());
    }
    files
}

/// The text files of a package: `deck.yaml` and every note file
/// (`p.assets` is not read).
pub fn write_texts(p: &Package, opts: &WriteOptions) -> Files {
    let mut files = Files::new();
    files.insert("deck.yaml".into(), write_manifest(&p.manifest).into_bytes());
    for f in &p.note_files {
        files.insert(f.path.clone(), write_note_file(&f.notes, opts).into_bytes());
    }
    files
}

/// Packs files into a ZIP archive (deflate), `deck.yaml` at the root.
pub fn files_to_zip(files: &Files) -> Vec<u8> {
    write_zip_to(Cursor::new(Vec::new()), files, &[], |_, _| Ok(()))
        .expect("in-memory zip")
        .into_inner()
}

/// Writes a ZIP archive (deflate) of the `texts` and of the files at the
/// `assets` paths to `w`, in path order, streaming: `asset(path, out)`
/// writes the bytes of each asset.
pub fn write_zip_to<W: Write + Seek>(
    w: W,
    texts: &Files,
    assets: &[String],
    mut asset: impl FnMut(&str, &mut dyn Write) -> std::io::Result<()>,
) -> std::io::Result<W> {
    let mut z = zip::ZipWriter::new(w);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut paths: Vec<&str> = texts.keys().map(String::as_str).collect();
    paths.extend(assets.iter().map(String::as_str));
    paths.sort_unstable();
    for path in paths {
        z.start_file(path, opts).map_err(std::io::Error::other)?;
        match texts.get(path) {
            Some(bytes) => z.write_all(bytes)?,
            None => asset(path, &mut z)?,
        }
    }
    z.finish().map_err(std::io::Error::other)
}
/// Writes a package as a ZIP archive.
pub fn write_zip(p: &Package, opts: &WriteOptions) -> Vec<u8> {
    files_to_zip(&write_package(p, opts))
}
