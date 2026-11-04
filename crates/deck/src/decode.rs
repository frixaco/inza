//! Decodes the strict YAML tree into the typed model.
//!
//! The decoder reports structural problems (unknown or missing fields, wrong
//! types, YAML rules). Semantic rules live in `validate`, which works on the
//! model alone. The decoder also records where every field is, so semantic
//! problems get line and column numbers.

use std::collections::{HashMap, HashSet};

use crate::error::{ErrorCode, Problem};
use crate::model::*;
use crate::yaml::{Node, NodeKind, Pos, Scalar, ScalarMap};

pub(crate) const DECK_FIELDS: &[&str] = &[
    "format",
    "format_version",
    "id",
    "title",
    "description",
    "language",
    "license",
];
pub(crate) const NOTE_FILE_FIELDS: &[&str] = &["notes"];
pub(crate) const NOTE_SHARED_FIELDS: &[&str] =
    &["id", "type", "tags", "language", "media", "personal"];
pub(crate) const PROMPT_RESPONSE_FIELDS: &[&str] =
    &["prompt", "answer", "hint", "typed", "reverse"];
pub(crate) const CLOZE_FIELDS: &[&str] = &["text", "extra", "typed"];
pub(crate) const OCCLUSION_FIELDS: &[&str] = &["prompt", "image", "masks", "hide", "extra"];
pub(crate) const PART_FIELDS: &[&str] = &["html", "label", "language", "media"];
pub(crate) const MEDIA_FIELDS: &[&str] = &["kind", "src", "alt", "label", "side"];
pub(crate) const IMAGE_FIELDS: &[&str] = &["src", "alt"];
pub(crate) const MASK_FIELDS: &[&str] = &["id", "answer", "shapes"];
pub(crate) const BOX_SHAPE_FIELDS: &[&str] = &["kind", "x", "y", "w", "h"];
pub(crate) const POLYGON_FIELDS: &[&str] = &["kind", "points"];

pub(crate) fn type_fields(t: NoteType) -> &'static [&'static str] {
    match t {
        NoteType::PromptResponse => PROMPT_RESPONSE_FIELDS,
        NoteType::Cloze => CLOZE_FIELDS,
        NoteType::Occlusion => OCCLUSION_FIELDS,
    }
}

/// Where each field path is in the source file.
#[derive(Default, Debug)]
pub(crate) struct Locator {
    pos: HashMap<String, Pos>,
    scalars: HashMap<String, (ScalarMap, String)>,
    /// Model paths that were written in a short form, mapped to the path the
    /// author wrote (`prompt[0].html` → `prompt`).
    aliases: HashMap<String, String>,
    /// Paths whose semantic problems are already explained by a decode
    /// problem.
    suppressed: HashSet<String>,
    /// Every suppressed path and each of its ancestors.
    suppressed_under: HashSet<String>,
}

/// `path` and each of its ancestors (`a[0].b`, `a[0]`, `a`), longest first.
/// Hash lookups on these keep the locator linear in the number of fields.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    std::iter::once(path).chain(
        path.char_indices()
            .rev()
            .filter(|(_, c)| matches!(c, '.' | '['))
            .map(|(i, _)| &path[..i]),
    )
}

impl Locator {
    pub fn display_path(&self, path: &str) -> String {
        for model in ancestors(path) {
            if let Some(shown) = self.aliases.get(model) {
                return format!("{shown}{}", &path[model.len()..]);
            }
        }
        path.to_string()
    }

    /// True when `path` is a suppressed path, or is inside or contains one.
    pub fn is_suppressed(&self, path: &str) -> bool {
        self.suppressed_under.contains(path) || ancestors(path).any(|a| self.suppressed.contains(a))
    }

    fn suppress(&mut self, path: &str) {
        if self.suppressed.insert(path.to_string()) {
            for a in ancestors(path) {
                if !self.suppressed_under.insert(a.to_string()) {
                    break;
                }
            }
        }
    }

    /// The position of a path, optionally at a byte offset inside its string
    /// value. Falls back to the nearest recorded ancestor.
    pub fn position(&self, path: &str, offset: Option<usize>) -> Option<Pos> {
        if let (Some(off), Some((map, value))) = (offset, self.scalars.get(path)) {
            return Some(map.pos(value, off));
        }
        let mut p = path.to_string();
        loop {
            if let Some(pos) = self.pos.get(&p) {
                return Some(*pos);
            }
            let cut = p.rfind(['.', '['])?;
            p.truncate(cut);
        }
    }
}

pub(crate) fn join(path: &str, field: &str) -> String {
    if path.is_empty() {
        field.to_string()
    } else {
        format!("{path}.{field}")
    }
}

pub(crate) fn index(path: &str, i: usize) -> String {
    format!("{path}[{i}]")
}

fn leaf(path: &str) -> &str {
    let last = path.rsplit('.').next().unwrap_or(path);
    last.split('[').next().unwrap_or(last)
}

/// Edit distance, for "did you mean" suggestions.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        prev = cur;
    }
    prev[b.len()]
}

pub(crate) fn closest<'a>(name: &str, options: &[&'a str]) -> Option<&'a str> {
    let lower = name.to_lowercase();
    options
        .iter()
        .map(|o| (distance(&lower, o), *o))
        .filter(|(d, o)| *d <= 2.max(o.len() / 4) && *d < o.len())
        .min_by_key(|(d, _)| *d)
        .map(|(_, o)| o)
}

pub(crate) struct Fields<'n> {
    entries: &'n [(crate::yaml::Key, Node)],
    pub pos: Pos,
}

impl<'n> Fields<'n> {
    pub fn get(&self, name: &str) -> Option<&'n Node> {
        self.entries
            .iter()
            .find(|(k, _)| k.name == name)
            .map(|(_, v)| v)
    }
}

/// Quotes a scalar's source text for a "quote it" fix.
fn quoted(raw: &str) -> String {
    format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(crate) struct Decoder<'l> {
    pub problems: Vec<Problem>,
    pub loc: &'l mut Locator,
    /// Context for unknown-field messages.
    pub note_type: Option<NoteType>,
}

impl<'l> Decoder<'l> {
    pub fn new(loc: &'l mut Locator) -> Self {
        Decoder {
            problems: Vec::new(),
            loc,
            note_type: None,
        }
    }

    fn err(&mut self, code: ErrorCode, path: &str, pos: Pos, message: String, fix: Option<String>) {
        let mut p = Problem::new(code, message).field(path).at(pos);
        if let Some(f) = fix {
            p = p.fix(f);
        }
        self.loc.suppress(path);
        self.problems.push(p);
    }

    pub fn suppress(&mut self, path: &str) {
        self.loc.suppress(path);
    }

    fn mark(&mut self, path: &str, node: &Node) {
        self.loc.pos.insert(path.to_string(), node.pos);
        if let (Some(map), NodeKind::Scalar(Scalar::Str(s))) = (&node.map, &node.kind) {
            self.loc
                .scalars
                .insert(path.to_string(), (map.clone(), s.clone()));
        }
    }

    fn wrong_type(&mut self, node: &Node, path: &str, expected: &str) {
        if matches!(node.kind, NodeKind::Invalid) {
            self.suppress(path);
            return;
        }
        if matches!(node.kind, NodeKind::Scalar(Scalar::Null)) {
            let raw = node.raw.as_deref().unwrap_or("");
            let message = if raw.is_empty() {
                format!(
                    "`{}` has no value. Write {expected}, or omit the field if it is optional.",
                    leaf(path)
                )
            } else {
                format!(
                    "`{}` is null. Omit an optional field instead of writing null; otherwise write {expected}.",
                    leaf(path)
                )
            };
            self.err(ErrorCode::FieldNull, path, node.pos, message, None);
            return;
        }
        self.err(
            ErrorCode::FieldWrongType,
            path,
            node.pos,
            format!(
                "`{}` must be {expected}, not {}.",
                leaf(path),
                node.type_name()
            ),
            None,
        );
    }

    /// A mapping with only `allowed` keys.
    pub fn fields<'n>(
        &mut self,
        node: &'n Node,
        path: &str,
        allowed: &[&str],
        what: &str,
    ) -> Option<Fields<'n>> {
        self.mark(path, node);
        let NodeKind::Map(entries) = &node.kind else {
            self.wrong_type(node, path, what);
            return None;
        };
        for (key, value) in entries {
            let kpath = join(path, &key.name);
            self.loc.pos.insert(kpath.clone(), value.pos);
            if !allowed.contains(&key.name.as_str()) {
                let (message, fix) = self.unknown_field_message(&key.name, allowed, what);
                self.err(ErrorCode::FieldUnknown, &kpath, key.pos, message, fix);
            }
        }
        Some(Fields {
            entries,
            pos: node.pos,
        })
    }

    fn unknown_field_message(
        &self,
        name: &str,
        allowed: &[&str],
        what: &str,
    ) -> (String, Option<String>) {
        let base = format!("`{name}` is not a field of {what}.");
        let note_level = allowed.contains(&"type") && allowed.contains(&"personal");
        if note_level {
            if let Some(t) = self.note_type {
                let others: Vec<NoteType> = NoteType::ALL
                    .into_iter()
                    .filter(|o| *o != t && type_fields(*o).contains(&name))
                    .collect();
                if !others.is_empty() {
                    let mut m = format!(
                        "`{name}` is not a field of {} notes; it belongs to {}.",
                        t.as_str(),
                        others
                            .iter()
                            .map(|o| format!("`{}`", o.as_str()))
                            .collect::<Vec<_>>()
                            .join(" and ")
                    );
                    if name == "hint" && t == NoteType::Cloze {
                        m.push_str(" For a cloze hint, add `title` to the span: <span data-cloze=\"c1\" title=\"hint\">.");
                    }
                    return (m, None);
                }
            }
            let renames: &[(&str, &str)] = &[
                ("front", "prompt"),
                ("question", "prompt"),
                ("back", "answer"),
                ("response", "answer"),
                ("note_type", "type"),
                ("kind", "type"),
                ("tag", "tags"),
                ("lang", "language"),
                ("audio", "media"),
                ("image", "media"),
            ];
            if let Some((_, to)) = renames.iter().find(|(from, _)| *from == name)
                && allowed.contains(to)
            {
                return (format!("{base} Use `{to}`."), Some(format!("{to}:")));
            }
        }
        if name == "lang" && allowed.contains(&"language") {
            return (format!("{base} Use `language`."), Some("language:".into()));
        }
        if name == "type" && allowed.contains(&"kind") {
            return (format!("{base} Use `kind`."), Some("kind:".into()));
        }
        if let Some(c) = closest(name, allowed) {
            return (format!("{base} Did you mean `{c}`?"), Some(format!("{c}:")));
        }
        (
            format!("{base} Allowed fields: {}.", allowed.join(", ")),
            None,
        )
    }

    pub fn missing(&mut self, fields: &Fields, path: &str, name: &str, hint: &str) {
        let p = join(path, name);
        self.err(
            ErrorCode::FieldMissing,
            &p,
            fields.pos,
            format!("The required field `{name}` is missing."),
            (!hint.is_empty()).then(|| hint.to_string()),
        );
    }

    /// A string scalar (any style). Reports nulls, coercions, and empty
    /// strings. Blank (whitespace-only) strings are left to `validate`.
    pub fn string(&mut self, node: &Node, path: &str) -> Option<String> {
        self.mark(path, node);
        match &node.kind {
            NodeKind::Scalar(Scalar::Str(s)) => {
                if s.is_empty() {
                    self.err(
                        ErrorCode::FieldEmptyString,
                        path,
                        node.pos,
                        format!("`{}` is an empty string. Write a value, or omit the field if it is optional.", leaf(path)),
                        None,
                    );
                    return None;
                }
                Some(s.clone())
            }
            NodeKind::Scalar(Scalar::Int(_) | Scalar::Float(_) | Scalar::Bool(_)) => {
                let raw = node.raw.clone().unwrap_or_default();
                let kind = if matches!(node.kind, NodeKind::Scalar(Scalar::Bool(_))) {
                    "a boolean"
                } else {
                    "a number"
                };
                let name = leaf(path);
                let fix = if path.ends_with(']') {
                    quoted(&raw)
                } else {
                    format!("{name}: {}", quoted(&raw))
                };
                self.err(
                    ErrorCode::FieldCoerced,
                    path,
                    node.pos,
                    format!("`{name}` must be text, but `{raw}` is {kind} in YAML. Quote it."),
                    Some(fix),
                );
                None
            }
            _ => {
                self.wrong_type(node, path, "text");
                None
            }
        }
    }

    pub fn list<'n>(&mut self, node: &'n Node, path: &str, what: &str) -> Option<&'n [Node]> {
        self.mark(path, node);
        match &node.kind {
            NodeKind::Seq(items) => Some(items),
            _ => {
                self.wrong_type(node, path, what);
                None
            }
        }
    }

    pub fn number(&mut self, node: &Node, path: &str) -> Option<f64> {
        self.mark(path, node);
        match &node.kind {
            NodeKind::Scalar(Scalar::Int(i)) => Some(*i as f64),
            NodeKind::Scalar(Scalar::Float(f)) => Some(*f),
            NodeKind::Scalar(Scalar::Str(s)) if s.trim().parse::<f64>().is_ok() => {
                self.err(
                    ErrorCode::FieldWrongType,
                    path,
                    node.pos,
                    format!(
                        "`{}` must be a number, not text. Remove the quotes.",
                        leaf(path)
                    ),
                    Some(if path.ends_with(']') {
                        s.trim().to_string()
                    } else {
                        format!("{}: {}", leaf(path), s.trim())
                    }),
                );
                None
            }
            _ => {
                self.wrong_type(node, path, "a number");
                None
            }
        }
    }

    /// An enum value given as text.
    pub fn keyword<T: Copy>(
        &mut self,
        node: &Node,
        path: &str,
        options: &[(&str, T)],
        code: ErrorCode,
        what: &str,
    ) -> Option<T> {
        let s = self.string(node, path)?;
        if let Some((_, v)) = options.iter().find(|(n, _)| *n == s) {
            return Some(*v);
        }
        let names: Vec<&str> = options.iter().map(|(n, _)| *n).collect();
        // Common other names of a shape or media kind, too far for
        // `closest`.
        let alias = match s.to_lowercase().as_str() {
            "rectangle" | "square" | "box" => Some("rect"),
            "circle" | "oval" => Some("ellipse"),
            "poly" => Some("polygon"),
            "img" | "picture" | "photo" => Some("image"),
            "sound" => Some("audio"),
            "movie" => Some("video"),
            _ => None,
        };
        let near = alias
            .filter(|a| names.contains(a))
            .or_else(|| closest(&s, &names));
        let mut message = format!(
            "`{s}` is not a valid {what}. Use {}.",
            names
                .iter()
                .map(|n| format!("`{n}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if let Some(n) = near {
            message = format!("`{s}` is not a valid {what}. Did you mean `{n}`?");
        }
        self.err(
            code,
            path,
            node.pos,
            message,
            near.map(|n| format!("{}: {n}", leaf(path))),
        );
        None
    }

    // ---- model pieces -------------------------------------------------

    pub fn content(&mut self, node: &Node, path: &str) -> Option<Content> {
        if let NodeKind::Scalar(Scalar::Str(_)) = &node.kind {
            let html = self.string(node, path)?;
            for model in [join(&index(path, 0), "html"), index(path, 0)] {
                self.loc
                    .aliases
                    .entry(model)
                    .or_insert_with(|| path.to_string());
            }
            // Keep the scalar map under the model path too.
            if let Some(entry) = self.loc.scalars.get(path).cloned() {
                self.loc
                    .scalars
                    .insert(join(&index(path, 0), "html"), entry);
            }
            return Some(vec![Part::html(html)]);
        }
        if !matches!(node.kind, NodeKind::Seq(_)) {
            self.mark(path, node);
            if matches!(
                node.kind,
                NodeKind::Scalar(Scalar::Int(_) | Scalar::Float(_) | Scalar::Bool(_))
            ) {
                self.string(node, path);
            } else {
                self.wrong_type(node, path, "an HTML string or a list of parts");
            }
            return None;
        }
        let items = self.list(node, path, "a list of parts")?;
        if items.is_empty() {
            self.err(
                ErrorCode::FieldEmptyList,
                path,
                node.pos,
                format!("`{}` needs at least one part.", leaf(path)),
                Some(format!("{}: Your content here", leaf(path))),
            );
            return None;
        }
        let mut parts = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let p = index(path, i);
            if let NodeKind::Scalar(Scalar::Str(s)) = &item.kind {
                self.mark(&p, item);
                self.err(
                    ErrorCode::FieldWrongType,
                    &p,
                    item.pos,
                    "Each item of a content list is a part (a mapping), not a string. Add `html:`."
                        .into(),
                    Some(format!("- html: {s}")),
                );
                parts.push(Part::default());
                continue;
            }
            parts.push(self.part(item, &p).unwrap_or_default());
        }
        Some(parts)
    }

    fn part(&mut self, node: &Node, path: &str) -> Option<Part> {
        let f = self.fields(node, path, PART_FIELDS, "a part")?;
        let mut part = Part::default();
        if let Some(n) = f.get("html") {
            part.html = self.string(n, &join(path, "html"));
            if part.html.is_none() {
                self.suppress(path);
            }
        }
        if let Some(n) = f.get("label") {
            part.label = self.string(n, &join(path, "label"));
        }
        if let Some(n) = f.get("language") {
            part.language = self.string(n, &join(path, "language"));
        }
        if let Some(n) = f.get("media") {
            part.media = self.media_list(n, &join(path, "media"));
        }
        Some(part)
    }

    pub fn media_list(&mut self, node: &Node, path: &str) -> Vec<Media> {
        let Some(items) = self.list(node, path, "a list of media") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let p = index(path, i);
            if let Some(m) = self.media(item, &p) {
                out.push(m);
            } else {
                // Later items shift; keep semantic paths from pointing at
                // the wrong item.
                self.suppress(path);
            }
        }
        out
    }

    fn media(&mut self, node: &Node, path: &str) -> Option<Media> {
        let f = self.fields(node, path, MEDIA_FIELDS, "a media item")?;
        let kind = match f.get("kind") {
            Some(n) => self.keyword(
                n,
                &join(path, "kind"),
                &[
                    ("image", MediaKind::Image),
                    ("audio", MediaKind::Audio),
                    ("video", MediaKind::Video),
                ],
                ErrorCode::MediaKindUnknown,
                "media kind",
            ),
            None => {
                self.missing(&f, path, "kind", "kind: image");
                None
            }
        };
        let src = match f.get("src") {
            Some(n) => self.string(n, &join(path, "src")),
            None => {
                self.missing(&f, path, "src", "src: assets/images/file.webp");
                None
            }
        };
        let alt = f
            .get("alt")
            .and_then(|n| self.string(n, &join(path, "alt")));
        let label = f
            .get("label")
            .and_then(|n| self.string(n, &join(path, "label")));
        let side = match f.get("side") {
            Some(n) => self
                .keyword(
                    n,
                    &join(path, "side"),
                    &[
                        ("both", Side::Both),
                        ("front", Side::Front),
                        ("back", Side::Back),
                    ],
                    ErrorCode::MediaSideUnknown,
                    "side",
                )
                .unwrap_or_default(),
            None => Side::Both,
        };
        Some(Media {
            kind: kind?,
            src: src?,
            alt,
            label,
            side,
        })
    }

    pub fn manifest(&mut self, root: &Node) -> Option<Manifest> {
        let f = self.fields(root, "", DECK_FIELDS, "deck.yaml")?;
        match f.get("format") {
            Some(n) => {
                if let Some(s) = self.string(n, "format")
                    && s != "open-deck"
                {
                    self.err(
                        ErrorCode::FormatUnknown,
                        "format",
                        n.pos,
                        format!("`format` must be `open-deck`, not `{s}`."),
                        Some("format: open-deck".into()),
                    );
                }
            }
            None => self.missing(&f, "", "format", "format: open-deck"),
        }
        let mut version = FORMAT_VERSION;
        if let Some(n) = f.get("format_version") {
            self.mark("format_version", n);
            match &n.kind {
                NodeKind::Scalar(Scalar::Int(v)) => {
                    version = if *v < 1 {
                        0
                    } else {
                        u32::try_from(*v).unwrap_or(u32::MAX)
                    }
                }
                NodeKind::Scalar(Scalar::Str(s)) if s.trim().parse::<i64>().is_ok() => {
                    self.err(
                        ErrorCode::FieldWrongType,
                        "format_version",
                        n.pos,
                        "`format_version` must be an integer, not text. Remove the quotes.".into(),
                        Some(format!("format_version: {}", s.trim())),
                    );
                }
                _ => self.wrong_type(n, "format_version", "the integer 1"),
            }
        }
        let id = match f.get("id") {
            Some(n) => self.string(n, "id"),
            None => {
                self.missing(&f, "", "id", "id: author/deck-name");
                None
            }
        };
        let title = match f.get("title") {
            Some(n) => self.string(n, "title"),
            None => {
                self.missing(&f, "", "title", "title: My Deck");
                None
            }
        };
        let description = f
            .get("description")
            .and_then(|n| self.string(n, "description"));
        let language = f.get("language").and_then(|n| self.string(n, "language"));
        let license = f.get("license").and_then(|n| self.string(n, "license"));
        Some(Manifest {
            format_version: version,
            id: id.unwrap_or_default(),
            title: title.unwrap_or_default(),
            description,
            language,
            license,
        })
    }

    /// Decodes one note. Returns the note (with placeholders where fields
    /// were invalid) or `None` when its type is unknown.
    pub fn note(&mut self, node: &Node) -> Option<Note> {
        let NodeKind::Map(_) = &node.kind else {
            self.mark("", node);
            self.wrong_type(
                node,
                "",
                "a note (a mapping with `id`, `type`, and its fields)",
            );
            return None;
        };
        // Read the type first, for better unknown-field messages.
        let type_node = match &node.kind {
            NodeKind::Map(e) => e.iter().find(|(k, _)| k.name == "type").map(|(_, v)| v),
            _ => None,
        };
        let note_type = type_node.and_then(|n| match &n.kind {
            NodeKind::Scalar(Scalar::Str(s)) => NoteType::parse(s),
            _ => None,
        });
        self.note_type = note_type;
        let mut allowed: Vec<&str> = NOTE_SHARED_FIELDS.to_vec();
        match note_type {
            Some(t) => allowed.extend(type_fields(t)),
            None => {
                for t in NoteType::ALL {
                    allowed.extend(type_fields(t));
                }
            }
        }
        let f = self.fields(node, "", &allowed, "a note")?;
        let id = match f.get("id") {
            Some(n) => self.string(n, "id"),
            None => {
                self.missing(&f, "", "id", "id: a-stable-id");
                None
            }
        };
        match (type_node, note_type) {
            (None, _) => self.missing(&f, "", "type", "type: prompt_response"),
            (Some(n), None) => {
                if let Some(s) = self.string(n, "type") {
                    let guess = match s.to_lowercase().as_str() {
                        "basic" | "qa" | "q&a" | "front_back" | "front-back" | "question"
                        | "flashcard" | "prompt-response" | "promptresponse" | "reverse"
                        | "basic_reverse" => Some("prompt_response"),
                        "image_occlusion" | "image-occlusion" | "io" => Some("occlusion"),
                        "clozes" | "cloze_deletion" => Some("cloze"),
                        other => closest(other, &["prompt_response", "cloze", "occlusion"]),
                    };
                    self.err(
                        ErrorCode::NoteTypeUnknown,
                        "type",
                        n.pos,
                        format!("`{s}` is not a note type. Use `prompt_response`, `cloze`, or `occlusion`."),
                        guess.map(|g| format!("type: {g}")),
                    );
                }
            }
            (Some(n), Some(_)) => {
                self.mark("type", n);
            }
        }
        let mut tags = Vec::new();
        if let Some(n) = f.get("tags")
            && let Some(items) = self.list(n, "tags", "a list of tags")
        {
            for (i, item) in items.iter().enumerate() {
                match self.string(item, &index("tags", i)) {
                    Some(t) => tags.push(t),
                    None => self.suppress("tags"),
                }
            }
        }
        let language = f.get("language").and_then(|n| self.string(n, "language"));
        let media = f
            .get("media")
            .map(|n| self.media_list(n, "media"))
            .unwrap_or_default();
        let personal = f.get("personal").and_then(|n| self.content(n, "personal"));
        let note_type = note_type?;
        let req_content = |d: &mut Self, name: &str, hint: &str| -> Content {
            match f.get(name) {
                Some(n) => d.content(n, name).unwrap_or_else(|| {
                    d.suppress(name);
                    Vec::new()
                }),
                None => {
                    d.missing(&f, "", name, hint);
                    Vec::new()
                }
            }
        };
        let opt_content = |d: &mut Self, name: &str| -> Option<Content> {
            let n = f.get(name)?;
            let c = d.content(n, name);
            if c.is_none() {
                d.suppress(name);
            }
            c
        };
        let body = match note_type {
            NoteType::PromptResponse => {
                let prompt = req_content(self, "prompt", "prompt: What is …?");
                let answer = req_content(self, "answer", "answer: The answer");
                let hint = opt_content(self, "hint");
                let typed = f.get("typed").and_then(|n| {
                    if let NodeKind::Scalar(Scalar::Bool(_)) = n.kind {
                        self.mark("typed", n);
                        self.err(
                            ErrorCode::FieldWrongType,
                            "typed",
                            n.pos,
                            "On a prompt_response note, `typed` is the expected answer as text, not a boolean.".into(),
                            Some("typed: the expected answer".into()),
                        );
                        return None;
                    }
                    self.string(n, "typed")
                });
                let reverse = opt_content(self, "reverse");
                NoteBody::PromptResponse(PromptResponse {
                    prompt,
                    answer,
                    hint,
                    typed,
                    reverse,
                })
            }
            NoteType::Cloze => {
                let text = req_content(
                    self,
                    "text",
                    "text: The capital of France is <span data-cloze=\"c1\">Paris</span>.",
                );
                let extra = opt_content(self, "extra");
                let mut typed = false;
                if let Some(n) = f.get("typed") {
                    self.mark("typed", n);
                    match &n.kind {
                        NodeKind::Scalar(Scalar::Bool(true)) => typed = true,
                        NodeKind::Scalar(Scalar::Bool(false)) => self.err(
                            ErrorCode::FieldInvalidValue,
                            "typed",
                            n.pos,
                            "`typed` on a cloze note is only ever `true`. Omit it instead of writing `false`.".into(),
                            None,
                        ),
                        NodeKind::Scalar(Scalar::Str(_)) => self.err(
                            ErrorCode::FieldWrongType,
                            "typed",
                            n.pos,
                            "On a cloze note, `typed` is the boolean `true`, without quotes.".into(),
                            Some("typed: true".into()),
                        ),
                        _ => self.wrong_type(n, "typed", "the boolean `true`"),
                    }
                }
                NoteBody::Cloze(Cloze { text, extra, typed })
            }
            NoteType::Occlusion => {
                let prompt = opt_content(self, "prompt");
                let image = match f.get("image") {
                    Some(n) => self.occlusion_image(n),
                    None => {
                        self.missing(
                            &f,
                            "",
                            "image",
                            "image:\n  src: assets/images/diagram.png\n  alt: Describe the image",
                        );
                        None
                    }
                };
                let image = image.unwrap_or_else(|| {
                    self.suppress("image");
                    self.suppress("masks");
                    OcclusionImage {
                        src: String::new(),
                        alt: String::new(),
                    }
                });
                let masks = match f.get("masks") {
                    Some(n) => self.masks(n),
                    None => {
                        self.missing(
                            &f,
                            "",
                            "masks",
                            "masks:\n  - id: m1\n    answer: The covered name\n    shapes:\n      - {kind: rect, x: 10, y: 10, w: 100, h: 40}",
                        );
                        Vec::new()
                    }
                };
                let hide = match f.get("hide") {
                    Some(n) => self
                        .keyword(
                            n,
                            "hide",
                            &[("all", Hide::All), ("one", Hide::One)],
                            ErrorCode::HideUnknown,
                            "`hide` value",
                        )
                        .unwrap_or_default(),
                    None => Hide::All,
                };
                let extra = opt_content(self, "extra");
                NoteBody::Occlusion(Occlusion {
                    prompt,
                    image,
                    masks,
                    hide,
                    extra,
                })
            }
        };
        Some(Note {
            id: id.unwrap_or_default(),
            tags,
            language,
            media,
            personal,
            body,
        })
    }

    fn occlusion_image(&mut self, node: &Node) -> Option<OcclusionImage> {
        let f = self.fields(
            node,
            "image",
            IMAGE_FIELDS,
            "an occlusion image (it has exactly `src` and `alt`)",
        )?;
        let src = match f.get("src") {
            Some(n) => self.string(n, "image.src"),
            None => {
                self.missing(&f, "image", "src", "src: assets/images/diagram.png");
                None
            }
        };
        let alt = match f.get("alt") {
            Some(n) => self.string(n, "image.alt"),
            None => {
                self.missing(&f, "image", "alt", "alt: Describe the image");
                None
            }
        };
        Some(OcclusionImage {
            src: src?,
            alt: alt?,
        })
    }

    fn masks(&mut self, node: &Node) -> Vec<Mask> {
        let Some(items) = self.list(node, "masks", "a list of masks") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let p = index("masks", i);
            let Some(f) = self.fields(
                item,
                &p,
                MASK_FIELDS,
                "a mask (it has exactly `id`, `answer`, and `shapes`)",
            ) else {
                self.suppress("masks");
                continue;
            };
            let id = match f.get("id") {
                Some(n) => self.string(n, &join(&p, "id")),
                None => {
                    self.missing(&f, &p, "id", "id: m1");
                    None
                }
            };
            let answer = match f.get("answer") {
                Some(n) => self.content(n, &join(&p, "answer")),
                None => {
                    self.missing(&f, &p, "answer", "answer: The covered name");
                    None
                }
            };
            let shapes = match f.get("shapes") {
                Some(n) => self.shapes(n, &join(&p, "shapes")),
                None => {
                    self.missing(
                        &f,
                        &p,
                        "shapes",
                        "shapes:\n  - {kind: rect, x: 10, y: 10, w: 100, h: 40}",
                    );
                    Vec::new()
                }
            };
            match (id, answer) {
                (Some(id), Some(answer)) => out.push(Mask { id, answer, shapes }),
                (id, answer) => {
                    // Keep a placeholder so card and index checks stay aligned.
                    self.suppress(&p);
                    out.push(Mask {
                        id: id.unwrap_or_default(),
                        answer: answer.unwrap_or_default(),
                        shapes,
                    });
                }
            }
        }
        out
    }

    fn shapes(&mut self, node: &Node, path: &str) -> Vec<Shape> {
        let Some(items) = self.list(node, path, "a list of shapes") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let p = index(path, i);
            let kind_node = match &item.kind {
                NodeKind::Map(e) => e.iter().find(|(k, _)| k.name == "kind").map(|(_, v)| v),
                _ => None,
            };
            let kind = match kind_node {
                Some(n) => self.keyword(
                    n,
                    &join(&p, "kind"),
                    &[("rect", 0), ("ellipse", 1), ("polygon", 2)],
                    ErrorCode::ShapeKindUnknown,
                    "shape kind",
                ),
                None => None,
            };
            let allowed = match kind {
                Some(2) => POLYGON_FIELDS,
                Some(_) => BOX_SHAPE_FIELDS,
                None => &["kind", "x", "y", "w", "h", "points"][..],
            };
            let Some(f) = self.fields(item, &p, allowed, "a shape") else {
                self.suppress(&p);
                continue;
            };
            if kind_node.is_none() {
                self.missing(&f, &p, "kind", "kind: rect");
            }
            let Some(kind) = kind else {
                self.suppress(&p);
                continue;
            };
            if kind == 2 {
                let Some(n) = f.get("points") else {
                    self.missing(&f, &p, "points", "points: [[0, 0], [100, 0], [50, 80]]");
                    continue;
                };
                let pp = join(&p, "points");
                let Some(list) = self.list(n, &pp, "a list of [x, y] points") else {
                    continue;
                };
                let mut points = Vec::new();
                let mut ok = true;
                for (j, pt) in list.iter().enumerate() {
                    let ptp = index(&pp, j);
                    self.mark(&ptp, pt);
                    match &pt.kind {
                        NodeKind::Seq(xy) if xy.len() == 2 => {
                            let x = self.number(&xy[0], &index(&ptp, 0));
                            let y = self.number(&xy[1], &index(&ptp, 1));
                            match (x, y) {
                                (Some(x), Some(y)) => points.push([x, y]),
                                _ => ok = false,
                            }
                        }
                        _ => {
                            ok = false;
                            self.err(
                                ErrorCode::ShapePolygonPoints,
                                &ptp,
                                pt.pos,
                                "Each polygon point is a pair `[x, y]` of numbers.".into(),
                                Some("[120, 80]".into()),
                            );
                        }
                    }
                }
                if ok {
                    out.push(Shape::Polygon { points });
                } else {
                    self.suppress(&p);
                }
                continue;
            }
            let mut vals = [0.0; 4];
            let mut ok = true;
            for (k, name) in ["x", "y", "w", "h"].iter().enumerate() {
                match f.get(name) {
                    Some(n) => match self.number(n, &join(&p, name)) {
                        Some(v) => vals[k] = v,
                        None => ok = false,
                    },
                    None => {
                        self.missing(&f, &p, name, &format!("{name}: 10"));
                        ok = false;
                    }
                }
            }
            if !ok {
                self.suppress(&p);
                continue;
            }
            let [x, y, w, h] = vals;
            out.push(if kind == 0 {
                Shape::Rect { x, y, w, h }
            } else {
                Shape::Ellipse { x, y, w, h }
            });
        }
        if out.len() != items.len() {
            self.suppress(path);
        }
        out
    }
}
