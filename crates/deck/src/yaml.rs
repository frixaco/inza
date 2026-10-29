//! Strict YAML 1.2 reading (DECK_DESIGN §1 "YAML rules").
//!
//! The event parser builds a small tree with positions. Anything the format
//! forbids (anchors, aliases, tags, merge keys, duplicate keys, several
//! documents, non-scalar keys) is reported here; the tree keeps going so that
//! every problem in a file is listed.

use std::collections::HashMap;

use saphyr_parser::{Event, Parser, ScalarStyle, Span};

use crate::error::{ErrorCode, Problem};

/// A 1-based line and column (columns count characters).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct Pos {
    pub line: u32,
    pub col: u32,
}

/// A scalar value after YAML 1.2 core schema resolution.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Scalar {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

#[derive(Clone, Debug)]
pub(crate) enum NodeKind {
    Map(Vec<(Key, Node)>),
    Seq(Vec<Node>),
    Scalar(Scalar),
    /// A node replaced after a reported error (alias, tagged value).
    Invalid,
}

#[derive(Clone, Debug)]
pub(crate) struct Key {
    pub name: String,
    pub pos: Pos,
}

#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub kind: NodeKind,
    pub pos: Pos,
    /// The source text of a scalar exactly as written (for fixes).
    pub raw: Option<String>,
    /// Maps byte offsets inside a string scalar back to source positions.
    pub map: Option<ScalarMap>,
}

/// Maps a byte offset inside a scalar's value to a position in the file.
#[derive(Clone, Debug)]
pub struct ScalarMap {
    /// Position of the value's first character.
    start: Pos,
    /// For literal block scalars: the indentation of content lines.
    block_indent: Option<u32>,
    /// True when offsets map exactly (single-line plain/quoted, literal block).
    exact: bool,
    /// Every `MARK_EVERY` bytes of the value: the byte offset, the newlines
    /// before it, and the characters since the last newline. A position is
    /// then found without scanning the value from its start, so a value with
    /// many problems stays linear.
    marks: Vec<(usize, u32, u32)>,
}

const MARK_EVERY: usize = 256;

fn marks(value: &str) -> Vec<(usize, u32, u32)> {
    let mut out = vec![(0, 0, 0)];
    let (mut lines, mut chars) = (0u32, 0u32);
    for (i, c) in value.char_indices() {
        if i >= out.last().map_or(0, |m| m.0) + MARK_EVERY {
            out.push((i, lines, chars));
        }
        if c == '\n' {
            lines += 1;
            chars = 0;
        } else {
            chars += 1;
        }
    }
    out
}

impl ScalarMap {
    pub(crate) fn pos(&self, value: &str, offset: usize) -> Pos {
        if !self.exact {
            return self.start;
        }
        let offset = value.floor_char_boundary(offset.min(value.len()));
        let (from, mut newlines, mut chars) = match self.marks.partition_point(|m| m.0 <= offset) {
            0 => (0, 0, 0),
            n => self.marks[n - 1],
        };
        for c in value[from..offset].chars() {
            if c == '\n' {
                newlines += 1;
                chars = 0;
            } else {
                chars += 1;
            }
        }
        match self.block_indent {
            Some(indent) => Pos {
                line: self.start.line + newlines,
                col: indent + chars + 1,
            },
            None => Pos {
                line: self.start.line,
                col: self.start.col + chars,
            },
        }
    }
}

impl Node {
    pub(crate) fn type_name(&self) -> &'static str {
        match &self.kind {
            NodeKind::Map(_) => "a mapping",
            NodeKind::Seq(_) => "a list",
            NodeKind::Scalar(Scalar::Null) => "null",
            NodeKind::Scalar(Scalar::Bool(_)) => "a boolean",
            NodeKind::Scalar(Scalar::Int(_)) | NodeKind::Scalar(Scalar::Float(_)) => "a number",
            NodeKind::Scalar(Scalar::Str(_)) => "text",
            NodeKind::Invalid => "an invalid value",
        }
    }
}

fn pos_of(span: &Span) -> Pos {
    Pos {
        line: span.start.line() as u32,
        col: span.start.col() as u32 + 1,
    }
}

/// Resolves a plain scalar with the YAML 1.2 core schema.
pub(crate) fn resolve_plain(s: &str) -> Scalar {
    match s {
        "" | "~" | "null" | "Null" | "NULL" => return Scalar::Null,
        "true" | "True" | "TRUE" => return Scalar::Bool(true),
        "false" | "False" | "FALSE" => return Scalar::Bool(false),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => {
            return Scalar::Float(f64::INFINITY);
        }
        "-.inf" | "-.Inf" | "-.INF" => return Scalar::Float(f64::NEG_INFINITY),
        ".nan" | ".NaN" | ".NAN" => return Scalar::Float(f64::NAN),
        _ => {}
    }
    if let Some(oct) = s.strip_prefix("0o")
        && !oct.is_empty()
        && oct.bytes().all(|b| (b'0'..=b'7').contains(&b))
    {
        return i64::from_str_radix(oct, 8)
            .map(Scalar::Int)
            .unwrap_or(Scalar::Float(f64::INFINITY));
    }
    if let Some(hex) = s.strip_prefix("0x")
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return i64::from_str_radix(hex, 16)
            .map(Scalar::Int)
            .unwrap_or(Scalar::Float(f64::INFINITY));
    }
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return match s.parse::<i64>() {
            Ok(v) => Scalar::Int(v),
            Err(_) => Scalar::Float(s.parse::<f64>().unwrap_or(f64::INFINITY)),
        };
    }
    if is_core_float(digits)
        && let Ok(v) = s.parse::<f64>()
    {
        return Scalar::Float(v);
    }
    Scalar::Str(s.to_string())
}

/// `( \. [0-9]+ | [0-9]+ ( \. [0-9]* )? ) ( [eE] [-+]? [0-9]+ )?`
fn is_core_float(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut frac_digits = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let f = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        frac_digits = i - f;
    }
    if int_digits == 0 && frac_digits == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
            i += 1;
        }
        let e = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == e {
            return false;
        }
    }
    i == b.len()
}

struct Builder<'s> {
    file: &'s str,
    src: &'s str,
    /// Byte offset of each character index (saphyr reports char indices).
    char_bytes: Vec<usize>,
    lines: Vec<&'s str>,
    problems: Vec<Problem>,
}

enum Frame {
    Map {
        pos: Pos,
        entries: Vec<(Key, Node)>,
        pending_key: Option<Option<Key>>,
        /// The line of each key so far, for duplicate checks.
        lines: HashMap<String, u32>,
    },
    Seq {
        pos: Pos,
        items: Vec<Node>,
    },
}

/// The field path of the node being built, such as `notes[1].answer`;
/// `key` is the key being read, if any.
fn path(stack: &[Frame], key: Option<&str>) -> String {
    let mut out = String::new();
    let name = |out: &mut String, n: &str| {
        if !out.is_empty() {
            out.push('.');
        }
        out.push_str(n);
    };
    for frame in stack {
        match frame {
            Frame::Seq { items, .. } => out.push_str(&format!("[{}]", items.len())),
            Frame::Map {
                pending_key: Some(Some(k)),
                ..
            } => name(&mut out, &k.name),
            // A key is being read, or the value of a bad key is skipped.
            Frame::Map { .. } => break,
        }
    }
    if let Some(key) = key {
        name(&mut out, key);
    }
    out
}

impl<'s> Builder<'s> {
    fn problem(&mut self, code: ErrorCode, pos: Pos, field: String, message: String) {
        let mut p = Problem::new(code, message).file(self.file).at(pos);
        if !field.is_empty() {
            p = p.field(field);
        }
        self.problems.push(p);
    }

    fn raw(&self, span: &Span) -> String {
        let s = span.start.index().min(self.char_bytes.len() - 1);
        let e = span.end.index().min(self.char_bytes.len() - 1);
        self.src[self.char_bytes[s]..self.char_bytes[e.max(s)]].to_string()
    }

    fn scalar_map(&self, span: &Span, style: ScalarStyle, value: &str) -> ScalarMap {
        let start = pos_of(span);
        match style {
            ScalarStyle::Plain | ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted => {
                let quoted = !matches!(style, ScalarStyle::Plain);
                let single_line = span.start.line() == span.end.line() && !value.contains('\n');
                let escapes = matches!(style, ScalarStyle::DoubleQuoted) && value.contains('\\')
                    || self.raw(span).contains('\\')
                    || (matches!(style, ScalarStyle::SingleQuoted) && value.contains('\''));
                ScalarMap {
                    start: Pos {
                        line: start.line,
                        col: start.col + u32::from(quoted),
                    },
                    block_indent: None,
                    exact: single_line && !escapes,
                    marks: if single_line && !escapes {
                        marks(value)
                    } else {
                        Vec::new()
                    },
                }
            }
            ScalarStyle::Literal => {
                // The span starts at the `|` indicator or at the content,
                // depending on the parser; find the first content line.
                let l = span.start.line();
                let on_indicator = self.lines.get(l.wrapping_sub(1)).is_some_and(|t| {
                    let t = t.split(" #").next().unwrap_or(t).trim_end();
                    let tail =
                        t.trim_end_matches(|c: char| c == '-' || c == '+' || c.is_ascii_digit());
                    tail.ends_with('|')
                });
                // 0-based index of the first content line.
                let first = if on_indicator { l } else { l - 1 };
                let mut indent = None;
                for line in self.lines.iter().skip(first) {
                    if line.trim().is_empty() {
                        continue;
                    }
                    indent = Some(line.len() - line.trim_start_matches(' ').len());
                    break;
                }
                ScalarMap {
                    start: Pos {
                        line: first as u32 + 1,
                        col: 1,
                    },
                    block_indent: indent.map(|i| i as u32),
                    exact: indent.is_some(),
                    marks: if indent.is_some() {
                        marks(value)
                    } else {
                        Vec::new()
                    },
                }
            }
            _ => ScalarMap {
                start,
                block_indent: None,
                exact: false,
                marks: Vec::new(),
            },
        }
    }

    fn attach(&mut self, stack: &mut [Frame], root: &mut Option<Node>, node: Node) {
        let pos = node.pos;
        let problem = match stack.last_mut() {
            None => {
                *root = Some(node);
                None
            }
            Some(Frame::Seq { items, .. }) => {
                items.push(node);
                None
            }
            Some(Frame::Map {
                entries,
                pending_key,
                lines,
                ..
            }) => match pending_key.take() {
                // This node is a key.
                None => {
                    *pending_key = Some(None);
                    match &node.kind {
                        NodeKind::Scalar(s) => {
                            let name = match s {
                                Scalar::Str(s) => s.clone(),
                                _ => node.raw.clone().unwrap_or_default(),
                            };
                            if name == "<<" && node.raw.as_deref() == Some("<<") {
                                Some((
                                    ErrorCode::YamlMergeKey,
                                    None,
                                    "Merge keys (`<<`) are not allowed. Write every field out in full."
                                        .to_string(),
                                ))
                            } else if let Some(first) = lines.get(&name) {
                                let message = format!(
                                    "The key `{name}` appears twice in this mapping (first on line {first}). Keep only one.",
                                );
                                Some((ErrorCode::YamlDuplicateKey, Some(name), message))
                            } else {
                                lines.insert(name.clone(), pos.line);
                                *pending_key = Some(Some(Key { name, pos }));
                                None
                            }
                        }
                        NodeKind::Invalid => None,
                        _ => Some((
                            ErrorCode::YamlComplexKey,
                            None,
                            "Mapping keys must be plain field names, not lists or mappings."
                                .to_string(),
                        )),
                    }
                }
                Some(Some(key)) => {
                    entries.push((key, node));
                    None
                }
                Some(None) => None,
            },
        };
        if let Some((code, key, message)) = problem {
            let field = path(&stack[..stack.len() - 1], None);
            let field = match key {
                Some(key) if field.is_empty() => key,
                Some(key) => format!("{field}.{key}"),
                None => field,
            };
            self.problem(code, pos, field, message);
        }
    }
}

/// The deepest nesting of lists and mappings, as deep as the parser allows
/// flow collections to nest. A deck needs about ten levels.
const MAX_NESTING: usize = 255;

/// Parses one YAML file strictly. Returns the root node (if any) and every
/// problem found.
pub(crate) fn parse(file: &str, src: &str) -> (Option<Node>, Vec<Problem>) {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut char_bytes: Vec<usize> = src.char_indices().map(|(i, _)| i).collect();
    char_bytes.push(src.len());
    let mut b = Builder {
        file,
        src,
        char_bytes,
        lines: src.split('\n').collect(),
        problems: Vec::new(),
    };
    let mut stack: Vec<Frame> = Vec::new();
    let mut root: Option<Node> = None;
    let mut documents = 0;
    // Depth of nodes being skipped because they carried a forbidden construct.
    for item in Parser::new_from_str(src) {
        let (event, span) = match item {
            Ok(ev) => ev,
            Err(e) => {
                let m = e.marker();
                b.problem(
                    ErrorCode::YamlSyntax,
                    Pos {
                        line: m.line() as u32,
                        col: m.col() as u32 + 1,
                    },
                    path(&stack, None),
                    format!("YAML syntax error: {}.", e.info()),
                );
                return (None, b.problems);
            }
        };
        let pos = pos_of(&span);
        match event {
            Event::StreamStart | Event::StreamEnd | Event::Nothing | Event::DocumentEnd => {}
            Event::DocumentStart(_) => {
                documents += 1;
                if documents == 2 {
                    b.problem(
                        ErrorCode::YamlMultipleDocuments,
                        pos,
                        path(&stack, None),
                        "A file holds one YAML document. Remove the `---` separator and the second document, or move it to its own file."
                            .into(),
                    );
                }
            }
            Event::Alias(_) => {
                b.problem(
                    ErrorCode::YamlAlias,
                    pos,
                    path(&stack, None),
                    "Aliases (`*name`) are not allowed. Write the value out in full.".into(),
                );
                let node = Node {
                    kind: NodeKind::Invalid,
                    pos,
                    raw: None,
                    map: None,
                };
                if documents <= 1 {
                    b.attach(&mut stack, &mut root, node);
                }
            }
            Event::Scalar(value, style, anchor, tag) => {
                let raw = b.raw(&span);
                let mut invalid = false;
                if anchor != 0 {
                    b.problem(
                        ErrorCode::YamlAnchor,
                        pos,
                        path(&stack, None),
                        "Anchors (`&name`) are not allowed. Write each value out in full.".into(),
                    );
                }
                if let Some(tag) = tag {
                    invalid = true;
                    b.problem(
                        ErrorCode::YamlTag,
                        pos,
                        path(&stack, None),
                        format!(
                            "Tags such as `{}{}` are not allowed. Remove the tag; quote the value if it is text.",
                            tag.handle.replace("tag:yaml.org,2002:", "!!"),
                            tag.suffix
                        ),
                    );
                }
                let scalar = match style {
                    ScalarStyle::Plain => resolve_plain(&value),
                    _ => Scalar::Str(value.to_string()),
                };
                let map =
                    matches!(scalar, Scalar::Str(_)).then(|| b.scalar_map(&span, style, &value));
                let node = Node {
                    kind: if invalid {
                        NodeKind::Invalid
                    } else {
                        NodeKind::Scalar(scalar)
                    },
                    pos,
                    raw: Some(raw),
                    map,
                };
                if documents <= 1 {
                    b.attach(&mut stack, &mut root, node);
                }
            }
            Event::SequenceStart(anchor, ref tag) | Event::MappingStart(anchor, ref tag) => {
                // The parser limits flow nesting but not block nesting
                // (`- - - …`); a tree that deep would overflow the stack.
                if stack.len() >= MAX_NESTING {
                    b.problem(
                        ErrorCode::YamlSyntax,
                        pos,
                        String::new(),
                        format!(
                            "YAML syntax error: values nest more than {MAX_NESTING} levels deep."
                        ),
                    );
                    return (None, b.problems);
                }
                if anchor != 0 {
                    b.problem(
                        ErrorCode::YamlAnchor,
                        pos,
                        path(&stack, None),
                        "Anchors (`&name`) are not allowed. Write each value out in full.".into(),
                    );
                }
                if tag.is_some() {
                    b.problem(
                        ErrorCode::YamlTag,
                        pos,
                        path(&stack, None),
                        "Tags (`!name`) are not allowed. Remove the tag.".into(),
                    );
                }
                if matches!(event, Event::SequenceStart(..)) {
                    stack.push(Frame::Seq {
                        pos,
                        items: Vec::new(),
                    });
                } else {
                    stack.push(Frame::Map {
                        pos,
                        entries: Vec::new(),
                        pending_key: None,
                        lines: HashMap::new(),
                    });
                }
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let node = match stack.pop() {
                    Some(Frame::Seq { pos, items }) => Node {
                        kind: NodeKind::Seq(items),
                        pos,
                        raw: None,
                        map: None,
                    },
                    Some(Frame::Map { pos, entries, .. }) => Node {
                        kind: NodeKind::Map(entries),
                        pos,
                        raw: None,
                        map: None,
                    },
                    None => continue,
                };
                if documents <= 1 {
                    b.attach(&mut stack, &mut root, node);
                }
            }
        }
    }
    (root, b.problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(src: &str) -> Vec<ErrorCode> {
        parse("t.yaml", src).1.into_iter().map(|p| p.code).collect()
    }

    #[test]
    fn core_schema() {
        assert_eq!(resolve_plain("19"), Scalar::Int(19));
        assert_eq!(resolve_plain("-3"), Scalar::Int(-3));
        assert_eq!(resolve_plain("0x1F"), Scalar::Int(31));
        assert_eq!(resolve_plain("1.5"), Scalar::Float(1.5));
        assert_eq!(resolve_plain("1e3"), Scalar::Float(1000.0));
        assert_eq!(resolve_plain("true"), Scalar::Bool(true));
        assert_eq!(resolve_plain("~"), Scalar::Null);
        // YAML 1.1 booleans are strings in 1.2.
        assert_eq!(resolve_plain("yes"), Scalar::Str("yes".into()));
        assert_eq!(resolve_plain("1.2.3"), Scalar::Str("1.2.3".into()));
        assert_eq!(
            resolve_plain("2024-01-01"),
            Scalar::Str("2024-01-01".into())
        );
        assert_eq!(resolve_plain("e5"), Scalar::Str("e5".into()));
    }

    #[test]
    fn forbidden_constructs() {
        assert_eq!(codes("a: 1\na: 2\n"), vec![ErrorCode::YamlDuplicateKey]);
        assert_eq!(
            codes("a: &x 1\nb: *x\n"),
            vec![ErrorCode::YamlAnchor, ErrorCode::YamlAlias]
        );
        assert_eq!(codes("a: !!str 1\n"), vec![ErrorCode::YamlTag]);
        assert_eq!(codes("a: !custom x\n"), vec![ErrorCode::YamlTag]);
        assert_eq!(codes("<<: {a: 1}\n"), vec![ErrorCode::YamlMergeKey]);
        assert_eq!(
            codes("a: 1\n---\nb: 2\n"),
            vec![ErrorCode::YamlMultipleDocuments]
        );
        assert_eq!(codes("? [a]\n: 1\n"), vec![ErrorCode::YamlComplexKey]);
        assert_eq!(codes("a: [1\n"), vec![ErrorCode::YamlSyntax]);
        // Near misses: distinct keys, a quoted "<<" value, a "&" inside text.
        assert!(codes("a: 1\nb: '<<'\nc: \"&x *y\"\nd: x & y\n").is_empty());
    }

    #[test]
    fn positions() {
        let (root, _) = parse("t.yaml", "a: x\nb:\n  c: |\n    line1\n    <b>\n");
        let root = root.unwrap();
        let NodeKind::Map(entries) = &root.kind else {
            panic!()
        };
        assert_eq!(entries[0].1.pos, Pos { line: 1, col: 4 });
        let NodeKind::Map(inner) = &entries[1].1.kind else {
            panic!()
        };
        let node = &inner[0].1;
        let NodeKind::Scalar(Scalar::Str(v)) = &node.kind else {
            panic!()
        };
        let off = v.find("<b>").unwrap();
        assert_eq!(
            node.map.as_ref().unwrap().pos(v, off),
            Pos { line: 5, col: 5 }
        );
        let (root, _) = parse("t.yaml", "k: 'ab<c'\n");
        let NodeKind::Map(e) = &root.unwrap().kind else {
            panic!()
        };
        let NodeKind::Scalar(Scalar::Str(v)) = &e[0].1.kind else {
            panic!()
        };
        assert_eq!(
            e[0].1.map.as_ref().unwrap().pos(v, 2),
            Pos { line: 1, col: 7 }
        );
    }
}
