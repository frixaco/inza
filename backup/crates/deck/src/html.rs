//! Safe HTML checks (DECK_DESIGN §6) and cloze span extraction (§8).
//!
//! Two passes. A strict fragment tokenizer reports everything outside the
//! allowlist with its byte offset and, where it can, a fix. When it finds
//! nothing, the fragment is parsed again with the parser of a browser
//! ([`inza_html::parse_checked`]), which must build the tree as written.
//! The allowlist and value rules come from [`inza_html::policy`], the same
//! rules the renderer applies, and cloze spans come from the renderer's
//! tree, so a deck that passes renders as checked.

use std::collections::HashMap;
use std::sync::OnceLock;

use inza_html::policy::{self, ColorName, Dir, ListType, Scope};
use inza_html::{HTML_ELEMENTS, MATHML_ELEMENTS, MATHVARIANTS, MAX_DEPTH, Node};

use crate::error::ErrorCode;
use crate::ids;
use crate::lang;

const VOID: &[&str] = &[
    "br", "hr", "img", "input", "wbr", "area", "base", "col", "embed", "link", "meta", "source",
    "track", "param", "keygen",
];
const RAW_TEXT: &[&str] = &[
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
];
const OPTIONAL_END: &[&str] = &[
    "p", "li", "dt", "dd", "rt", "rp", "tr", "td", "th", "thead", "tbody", "tfoot",
];
const CLOSES_P: &[&str] = &[
    "p",
    "div",
    "ul",
    "ol",
    "dl",
    "table",
    "pre",
    "blockquote",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
];

fn is_html(name: &str) -> bool {
    policy::html_element(name).is_some()
}
fn is_mathml(name: &str) -> bool {
    policy::mathml_element(name).is_some()
}

/// The palette names, for messages.
fn palette() -> String {
    ColorName::ALL.map(ColorName::as_str).join(", ")
}

/// One HTML problem at a byte offset in the checked string.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Issue {
    pub offset: usize,
    pub code: ErrorCode,
    pub message: String,
    pub fix: Option<String>,
}

/// A cloze span found in a cloze note's `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClozeSpan {
    /// The cloze ID (`c1`).
    pub id: String,
    /// The `title` hint, if any.
    pub hint: Option<String>,
    /// The span's inner HTML.
    pub answer_html: String,
    /// The expected typed answer: the answer's text without tags, with the
    /// content of `rt` and `rp` left out (§8 typed answers).
    pub answer_text: String,
}

#[derive(Debug, Default)]
pub(crate) struct Checked {
    pub issues: Vec<Issue>,
    pub clozes: Vec<ClozeSpan>,
}

#[derive(Clone, Debug)]
struct Attr {
    name: String,
    value: Option<String>,
    offset: usize,
}

#[derive(Debug)]
struct Tag {
    name: String,
    attrs: Vec<Attr>,
    self_closing: bool,
    start: usize,
    end: usize,
}

struct Open {
    name: String,
    start: usize,
}

struct ActiveCloze {
    stack_index: usize,
    id: String,
    content_start: usize,
    has_text: bool,
}

struct Checker<'a> {
    src: &'a str,
    cloze_text: bool,
    out: Checked,
    stack: Vec<Open>,
    cloze: Option<ActiveCloze>,
    /// Elements closed early by a misnested end tag; their own end tag,
    /// when it comes, was already reported.
    closed_early: HashMap<String, usize>,
    /// How many elements of each name are on `stack`, so no check scans the
    /// whole stack on every tag: deeply nested input stays linear.
    open: HashMap<String, usize>,
    /// Elements nest deeper than [`MAX_DEPTH`] (reported once).
    too_deep: bool,
    /// A tag has more than [`MAX_ATTRS`] attributes.
    too_many_attrs: bool,
}

/// No element takes more than six attributes; a tag with more than this
/// is one problem, so the checks and fixes stay linear in its size (each
/// attribute problem shows the tag without it).
const MAX_ATTRS: usize = 16;

fn entities() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        entities::ENTITIES
            .iter()
            .filter(|e| e.entity.ends_with(';'))
            .map(|e| (e.entity, e.characters))
            .collect()
    })
}

/// Shows `src` with `src[start..end]` replaced. Long strings are cut to the
/// line that contains the change, and a long line to the text around it, so
/// every fix stays short however many problems a long line has.
/// The offset after the end tag that closes the `name` element whose start
/// tag ends at `from`, counting nested elements of the same name.
fn element_end(src: &str, name: &str, from: usize) -> Option<usize> {
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut depth = 0usize;
    let mut i = from;
    while let Some(p) = src[i..].find('<') {
        let at = i + p;
        let rest = &src[at..];
        if rest.starts_with(&close) {
            if depth == 0 {
                return Some(at + close.len());
            }
            depth -= 1;
        } else if rest.starts_with(&open) && rest[open.len()..].starts_with([' ', '>', '\t', '\n'])
        {
            depth += 1;
        }
        i = at + 1;
    }
    None
}

pub(crate) fn replaced(src: &str, start: usize, end: usize, with: &str) -> String {
    const AROUND: usize = 80;
    if src.len() - (end - start) + with.len() <= 160 && !src.contains('\n') {
        return format!("{}{}{}", &src[..start], with, &src[end..]);
    }
    let from = src.floor_char_boundary(start.saturating_sub(AROUND));
    let to = src.ceil_char_boundary(end.saturating_add(AROUND).min(src.len()));
    let line_start = src[from..start].rfind('\n').map_or(from, |i| from + i + 1);
    let line_end = src[end..to].find('\n').map_or(to, |i| end + i);
    format!("{}{}{}", &src[line_start..start], with, &src[end..line_end])
        .trim()
        .to_string()
}

fn attr_text(a: &Attr) -> String {
    match &a.value {
        None => a.name.clone(),
        Some(v) => format!(
            "{}=\"{}\"",
            a.name,
            v.replace('&', "&amp;").replace('"', "&quot;")
        ),
    }
}

fn build_tag(name: &str, attrs: &[Attr]) -> String {
    let mut s = format!("<{name}");
    for a in attrs {
        s.push(' ');
        s.push_str(&attr_text(a));
    }
    s.push('>');
    s
}

impl<'a> Checker<'a> {
    fn issue(
        &mut self,
        offset: usize,
        code: ErrorCode,
        message: impl Into<String>,
        fix: Option<String>,
    ) {
        self.out.issues.push(Issue {
            offset,
            code,
            message: message.into(),
            fix,
        });
    }

    fn text(&mut self, s: &str) {
        if let Some(c) = &mut self.cloze {
            c.has_text |= !s.trim().is_empty();
        }
    }

    fn run(&mut self) {
        let src = self.src;
        let b = src.as_bytes();
        let mut i = 0;
        let mut text_start = 0;
        while i < b.len() {
            match b[i] {
                b'<' => {
                    self.text(&src[text_start..i]);
                    i = self.markup(i);
                    text_start = i;
                }
                b'&' => {
                    self.text(&src[text_start..i]);
                    let (next, decoded) = self.reference(i);
                    self.text(&decoded);
                    i = next;
                    text_start = i;
                }
                _ => i += 1,
            }
        }
        self.text(&src[text_start..]);
        // Anything still open.
        while let Some(open) = self.stack.pop() {
            let idx = self.stack.len();
            self.finish_cloze_if(idx);
            if !OPTIONAL_END.contains(&open.name.as_str())
                && (is_html(&open.name) || is_mathml(&open.name))
            {
                let body = src.trim_end();
                let fix = (body.len() + open.name.len() + 3 <= 160)
                    .then(|| format!("{body}</{}>", open.name));
                self.issue(
                    open.start,
                    ErrorCode::HtmlUnclosedElement,
                    format!(
                        "<{}> is never closed. Add </{}> where it ends.",
                        open.name, open.name
                    ),
                    fix,
                );
            }
        }
    }

    /// Parses a character reference at `i` (which is `&`).
    fn reference(&mut self, i: usize) -> (usize, String) {
        let src = self.src;
        let rest = &src[i..];
        let end = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '#'))
            .map_or(rest.len(), |(j, _)| j);
        if rest[end..].starts_with(';') {
            let body = &rest[1..end];
            let full = &rest[..=end];
            if let Some(num) = body.strip_prefix('#') {
                let parsed = if let Some(hex) = num.strip_prefix(['x', 'X']) {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    num.parse::<u32>().ok()
                };
                if let Some(c) = parsed.filter(|&n| n != 0).and_then(char::from_u32) {
                    return (i + end + 1, c.to_string());
                }
                self.issue(
                    i,
                    ErrorCode::HtmlSyntax,
                    format!("`{full}` is not a valid character reference."),
                    None,
                );
                return (i + end + 1, String::new());
            }
            if let Some(chars) = entities().get(full) {
                return (i + end + 1, (*chars).to_string());
            }
            if !body.is_empty() {
                self.issue(
                    i,
                    ErrorCode::HtmlUnescapedAmp,
                    format!("`{full}` is not an HTML character reference. Write `&amp;` for a literal `&`."),
                    Some(replaced(src, i, i + 1, "&amp;")),
                );
                return (i + 1, "&".into());
            }
        }
        let word = &rest[1..end];
        let message = if !word.is_empty() && entities().contains_key(format!("&{word};").as_str()) {
            format!(
                "Character reference `&{word}` needs a closing `;`, or write `&amp;` for a literal `&`."
            )
        } else {
            "Write `&amp;` for a literal `&`.".to_string()
        };
        self.issue(
            i,
            ErrorCode::HtmlUnescapedAmp,
            message,
            Some(replaced(src, i, i + 1, "&amp;")),
        );
        (i + 1, "&".into())
    }

    /// Handles markup starting at `i` (which is `<`); returns the next offset.
    fn markup(&mut self, i: usize) -> usize {
        let src = self.src;
        let rest = &src[i..];
        if rest.starts_with("<!--") {
            let end = rest.find("-->").map_or(src.len(), |e| i + e + 3);
            self.issue(
                i,
                ErrorCode::HtmlComment,
                "HTML comments are not allowed in content. Use a YAML comment (`# ...`) on its own line instead.",
                Some(replaced(src, i, end, "")),
            );
            return end;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            let end = rest.find('>').map_or(src.len(), |e| i + e + 1);
            let doctype = rest
                .get(..9)
                .is_some_and(|s| s.eq_ignore_ascii_case("<!doctype"));
            if doctype {
                self.issue(
                    i,
                    ErrorCode::HtmlDocument,
                    "Content is an HTML fragment, not a document. Remove the <!DOCTYPE>.",
                    Some(replaced(src, i, end, "")),
                );
            } else {
                self.issue(
                    i,
                    ErrorCode::HtmlSyntax,
                    format!(
                        "`{}` is not allowed in content.",
                        &src[i..src.floor_char_boundary(end.min(i + 20))]
                    ),
                    None,
                );
            }
            return end;
        }
        let after = rest.as_bytes().get(1).copied();
        if after == Some(b'/') && rest.as_bytes().get(2).is_some_and(u8::is_ascii_alphabetic) {
            return self.end_tag(i);
        }
        if after.is_some_and(|c| c.is_ascii_alphabetic()) {
            return match self.parse_tag(i) {
                Some(tag) => self.start_tag(tag),
                None => src.len(),
            };
        }
        self.issue(
            i,
            ErrorCode::HtmlUnescapedLt,
            "Write `&lt;` for a literal `<`.",
            Some(replaced(src, i, i + 1, "&lt;")),
        );
        self.text("<");
        i + 1
    }

    fn parse_tag(&mut self, start: usize) -> Option<Tag> {
        let src = self.src;
        let b = src.as_bytes();
        let mut i = start + 1;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'/' && b[i] != b'>' {
            i += 1;
        }
        let name = src[start + 1..i].to_ascii_lowercase();
        let mut attrs = Vec::new();
        let mut self_closing = false;
        loop {
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= b.len() {
                self.issue(
                    start,
                    ErrorCode::HtmlSyntax,
                    format!("The <{name}> tag is not closed with `>`."),
                    None,
                );
                return None;
            }
            match b[i] {
                b'>' => {
                    i += 1;
                    break;
                }
                b'/' => {
                    if b.get(i + 1) == Some(&b'>') {
                        self_closing = true;
                        i += 2;
                        break;
                    }
                    i += 1;
                    continue;
                }
                b'"' | b'\'' | b'<' | b'=' => {
                    self.issue(
                        i,
                        ErrorCode::HtmlSyntax,
                        format!("Unexpected `{}` inside the <{name}> tag.", b[i] as char),
                        None,
                    );
                    return None;
                }
                _ => {}
            }
            let name_start = i;
            while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'/' | b'>' | b'=')
            {
                i += 1;
            }
            let attr_name = src[name_start..i].to_ascii_lowercase();
            let mut j = i;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            let mut value = None;
            if b.get(j) == Some(&b'=') {
                j += 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                match b.get(j) {
                    Some(&q) if q == b'"' || q == b'\'' => {
                        let Some(end) = src[j + 1..].find(q as char) else {
                            self.issue(
                                j,
                                ErrorCode::HtmlSyntax,
                                format!("The value of `{attr_name}` has no closing quote."),
                                None,
                            );
                            return None;
                        };
                        value = Some(decode_attr(&src[j + 1..j + 1 + end]));
                        i = j + 1 + end + 1;
                    }
                    Some(_) => {
                        let vs = j;
                        while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                            j += 1;
                        }
                        let raw = &src[vs..j];
                        if raw.is_empty() {
                            self.issue(
                                vs,
                                ErrorCode::HtmlSyntax,
                                format!("`{attr_name}=` has no value."),
                                None,
                            );
                        } else if raw.contains(['"', '\'', '<', '=', '`']) {
                            self.issue(
                                vs,
                                ErrorCode::HtmlSyntax,
                                format!("Quote the value of `{attr_name}`."),
                                Some(format!("{attr_name}=\"{raw}\"")),
                            );
                        }
                        value = Some(decode_attr(raw));
                        i = j;
                    }
                    None => {
                        self.issue(
                            j,
                            ErrorCode::HtmlSyntax,
                            format!("`{attr_name}=` has no value."),
                            None,
                        );
                        return None;
                    }
                }
            }
            attrs.push(Attr {
                name: attr_name,
                value,
                offset: name_start,
            });
        }
        Some(Tag {
            name,
            attrs,
            self_closing,
            start,
            end: i,
        })
    }

    fn end_tag(&mut self, start: usize) -> usize {
        let src = self.src;
        let rest = &src[start..];
        let Some(close) = rest.find('>') else {
            self.issue(
                start,
                ErrorCode::HtmlSyntax,
                "This end tag is not closed with `>`.",
                None,
            );
            return src.len();
        };
        let end = start + close + 1;
        let inner = &rest[2..close];
        let name = inner.trim_end().to_ascii_lowercase();
        if name.contains(|c: char| c.is_whitespace()) {
            self.issue(
                start,
                ErrorCode::HtmlSyntax,
                "End tags cannot have attributes.",
                None,
            );
        }
        let name = name.split_whitespace().next().unwrap_or("").to_string();
        if VOID.contains(&name.as_str()) {
            if name == "br" || name == "hr" {
                self.issue(
                    start,
                    ErrorCode::HtmlUnexpectedEndTag,
                    format!("<{name}> has no end tag. Write <{name}>."),
                    Some(replaced(src, start, end, &format!("<{name}>"))),
                );
            }
            return end;
        }
        // Found only when open, so the scan stops at an element that is
        // then popped: linear over the whole fragment.
        let pos = (self.open.get(&name).copied().unwrap_or(0) > 0)
            .then(|| self.stack.iter().rposition(|e| e.name == name))
            .flatten();
        let Some(pos) = pos else {
            if let Some(n) = self.closed_early.get_mut(&name).filter(|n| **n > 0) {
                *n -= 1;
                return end;
            }
            if is_html(&name) || is_mathml(&name) {
                self.issue(
                    start,
                    ErrorCode::HtmlUnexpectedEndTag,
                    format!("</{name}> has no matching <{name}>. Remove it or add the start tag."),
                    Some(replaced(src, start, end, "")),
                );
            }
            return end;
        };
        let blocking: Vec<String> = self.stack[pos + 1..]
            .iter()
            .filter(|e| {
                !OPTIONAL_END.contains(&e.name.as_str()) && (is_html(&e.name) || is_mathml(&e.name))
            })
            .map(|e| e.name.clone())
            .collect();
        if let Some(inner) = blocking.last() {
            self.issue(
                start,
                ErrorCode::HtmlUnclosedElement,
                format!("Close <{inner}> before </{name}>. Elements must nest: <{name}><{inner}>…</{inner}></{name}>."),
                None,
            );
            for b in blocking {
                *self.closed_early.entry(b).or_default() += 1;
            }
        }
        self.pop_to(pos);
        end
    }

    /// Pops elements down to (and including) stack index `pos`.
    fn pop_to(&mut self, pos: usize) {
        while self.stack.len() > pos {
            let idx = self.stack.len() - 1;
            self.finish_cloze_if(idx);
            if let Some(e) = self.stack.pop()
                && let Some(n) = self.open.get_mut(&e.name)
            {
                *n -= 1;
            }
        }
    }

    fn finish_cloze_if(&mut self, stack_index: usize) {
        if self
            .cloze
            .as_ref()
            .is_some_and(|c| c.stack_index == stack_index)
        {
            let c = self.cloze.take().expect("checked");
            if !c.has_text {
                self.issue(
                    c.content_start,
                    ErrorCode::ClozeEmptyAnswer,
                    format!(
                        "Cloze `{}` has no answer text. Put the hidden answer inside the span.",
                        c.id
                    ),
                    Some(format!("<span data-cloze=\"{}\">answer</span>", c.id)),
                );
            }
        }
    }

    /// Closes elements with optional end tags that `name` implicitly ends.
    fn implied_end(&mut self, name: &str) {
        let (targets, boundary): (&[&str], &[&str]) = match name {
            "li" => (&["li"], &["ul", "ol"]),
            "dt" | "dd" => (&["dt", "dd"], &["dl"]),
            // Outside <ruby>, a browser nests them instead.
            "rt" | "rp" if self.open.get("ruby").is_some_and(|n| *n > 0) => {
                (&["rt", "rp"], &["ruby"])
            }
            "td" | "th" => (&["td", "th"], &["tr", "table"]),
            "tr" => (&["tr", "td", "th"], &["thead", "tbody", "tfoot", "table"]),
            "thead" | "tbody" | "tfoot" => {
                (&["thead", "tbody", "tfoot", "tr", "td", "th"], &["table"])
            }
            n if CLOSES_P.contains(&n) => (
                &["p"],
                &["div", "blockquote", "li", "dd", "td", "th", "table", "math"],
            ),
            _ => return,
        };
        // Find the deepest target above the boundary, with only optional-end
        // elements above it. The scan stops at the first element that is not
        // optional-end, so it never walks a deep stack.
        for idx in (0..self.stack.len()).rev() {
            let n = self.stack[idx].name.as_str();
            if boundary.contains(&n) {
                return;
            }
            if targets.contains(&n) {
                self.pop_to(idx);
                return;
            }
            if !OPTIONAL_END.contains(&n) {
                return;
            }
        }
    }

    /// Handles a start tag; returns the offset after it (and after the raw
    /// text of elements such as <script>).
    fn start_tag(&mut self, tag: Tag) -> usize {
        let name = tag.name.clone();
        let in_math = self.open.get("math").is_some_and(|n| *n > 0);
        let allowed = is_html(&name) || is_mathml(&name);
        if !allowed {
            self.element_issue(&tag);
        } else if is_mathml(&name) && name != "math" && !in_math {
            let end = if tag.self_closing {
                tag.end
            } else {
                element_end(self.src, &name, tag.end).unwrap_or(tag.end)
            };
            self.issue(
                tag.start,
                ErrorCode::HtmlMathmlOutsideMath,
                format!("<{name}> is MathML and must be inside <math>."),
                Some(format!("<math>{}</math>", &self.src[tag.start..end])),
            );
        } else if in_math && (is_html(&name) || name == "math") {
            self.issue(
                tag.start,
                ErrorCode::HtmlHtmlInsideMath,
                format!("<{name}> cannot be inside <math>. Use MathML elements such as <mi>, <mn>, <mo>, and <mtext>."),
                None,
            );
        }
        let mut cloze_start = None;
        if tag.attrs.len() > MAX_ATTRS {
            self.too_many_attrs = true;
            self.issue(
                tag.start,
                ErrorCode::HtmlAttributeNotAllowed,
                format!(
                    "<{name}> has {} attributes. An element takes only a few, such as `lang`, `dir`, and `title`; remove the others.",
                    tag.attrs.len()
                ),
                None,
            );
        } else if allowed {
            cloze_start = self.check_attrs(&tag);
        }
        if RAW_TEXT.contains(&name.as_str()) && !tag.self_closing {
            // Skip the raw text up to the end tag; it was reported above.
            let close = format!("</{name}");
            let rest = &self.src[tag.end..];
            let found = rest.match_indices("</").map(|(p, _)| p).find(|&p| {
                rest.as_bytes()
                    .get(p..p + close.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(close.as_bytes()))
            });
            let skip = found.map_or(rest.len(), |p| {
                let after = &rest[p..];
                p + after.find('>').map_or(after.len(), |e| e + 1)
            });
            return tag.end + skip;
        }
        if VOID.contains(&name.as_str()) {
            return tag.end;
        }
        if tag.self_closing {
            if is_mathml(&name) {
                return tag.end;
            }
            if allowed {
                self.issue(
                    tag.start,
                    ErrorCode::HtmlSelfClosing,
                    format!("HTML ignores `/>` on <{name}>. Write <{name}></{name}>."),
                    Some(replaced(
                        self.src,
                        tag.start,
                        tag.end,
                        &format!("{}</{name}>", build_tag(&name, &tag.attrs)),
                    )),
                );
            }
            return tag.end;
        }
        self.implied_end(&name);
        if self.stack.len() >= MAX_DEPTH && !self.too_deep {
            self.too_deep = true;
            self.issue(
                tag.start,
                ErrorCode::HtmlTooDeep,
                format!("Elements nest more than {MAX_DEPTH} deep. Flatten the markup."),
                None,
            );
        }
        *self.open.entry(name.clone()).or_default() += 1;
        self.stack.push(Open {
            name,
            start: tag.start,
        });
        if let Some(id) = cloze_start {
            self.cloze = Some(ActiveCloze {
                stack_index: self.stack.len() - 1,
                id,
                content_start: tag.end,
                has_text: false,
            });
        }
        tag.end
    }

    fn element_issue(&mut self, tag: &Tag) {
        let name = tag.name.as_str();
        // The <audio>, <video>, or <picture> around it has the problem.
        let in_media = ["audio", "video", "picture"]
            .iter()
            .any(|p| self.open.get(*p).is_some_and(|n| *n > 0));
        if matches!(name, "source" | "track") && in_media {
            return;
        }
        let get = |n: &str| {
            tag.attrs
                .iter()
                .find(|a| a.name == n)
                .and_then(|a| a.value.clone())
        };
        let (code, message, fix): (ErrorCode, String, Option<String>) = match name {
            "img" | "picture" | "svg" | "audio" | "video" | "source" | "track" | "embed" | "object" => {
                let kind = match name {
                    "audio" => "audio",
                    "video" => "video",
                    _ => "image",
                };
                let src = get("src").unwrap_or_default();
                let file = src.rsplit('/').next().filter(|f| !f.is_empty()).unwrap_or("file");
                let path = if src.starts_with("assets/") {
                    src.clone()
                } else {
                    format!("assets/{}/{file}", if kind == "audio" { "audio" } else if kind == "video" { "video" } else { "images" })
                };
                let extra = if kind == "image" {
                    format!("\n    alt: {}", get("alt").filter(|a| !a.trim().is_empty()).unwrap_or("Describe the image".into()))
                } else {
                    String::new()
                };
                (
                    ErrorCode::HtmlMediaElement,
                    format!(
                        "<{name}> is not allowed in HTML. Images, audio, and video are media: remove the element and add a media item to the part."
                    ),
                    Some(format!("media:\n  - kind: {kind}\n    src: {path}{extra}")),
                )
            }
            "html" | "head" | "body" | "meta" | "link" | "base" => (
                ErrorCode::HtmlDocument,
                format!("Content is an HTML fragment, not a document. Remove <{name}> and keep only the content."),
                None,
            ),
            "script" => (
                ErrorCode::HtmlElementNotAllowed,
                "Scripts are not allowed. Deck files contain content only; the app owns behaviour.".into(),
                None,
            ),
            "style" => (
                ErrorCode::HtmlElementNotAllowed,
                "Deck CSS is not allowed; the app renders content. Use <mark>, <strong>, <em>, or a color in `style` on <span>.".into(),
                None,
            ),
            "font" => {
                let color = get("color").map(|c| nearest_color(&c));
                (
                    ErrorCode::HtmlElementNotAllowed,
                    "<font> is not allowed. Use <span> with a color in `style`.".into(),
                    Some(match color {
                        Some(c) => format!("<span style=\"color: {c}\">…</span>"),
                        None => "<span>…</span>".into(),
                    }),
                )
            }
            _ => {
                let suggestion = match name {
                    "strike" => Some("s"),
                    "tt" => Some("code"),
                    "big" => Some("strong"),
                    "cite" | "dfn" | "q" => Some("em"),
                    "abbr" | "label" | "time" | "data" => Some("span"),
                    "center" | "section" | "article" | "header" | "footer" | "main" | "aside" | "nav" | "figure"
                    | "figcaption" | "address" | "details" | "summary" => Some("div"),
                    _ => None,
                };
                let mathish = name.starts_with('m') && !is_html(name) && name.len() > 1
                    || matches!(name, "semantics" | "annotation" | "annotation-xml" | "none");
                let message = match suggestion {
                    Some(s) => format!("<{name}> is not an allowed element. Use <{s}> instead."),
                    None if mathish => format!(
                        "<{name}> is not an allowed MathML element. Allowed: {}.",
                        MATHML_ELEMENTS.join(", ")
                    ),
                    None => format!(
                        "<{name}> is not an allowed element. Allowed: {}, and MathML inside <math>.",
                        HTML_ELEMENTS.join(", ")
                    ),
                };
                let fix = suggestion.map(|s| {
                    let kept: Vec<Attr> = tag
                        .attrs
                        .iter()
                        .filter(|a| matches!(a.name.as_str(), "lang" | "dir" | "title"))
                        .cloned()
                        .collect();
                    format!("{}…</{s}>", build_tag(s, &kept))
                });
                (ErrorCode::HtmlElementNotAllowed, message, fix)
            }
        };
        self.issue(tag.start, code, message, fix);
    }

    /// Checks attributes. Returns cloze data when this tag opens a cloze.
    fn check_attrs(&mut self, tag: &Tag) -> Option<String> {
        let name = tag.name.as_str();
        let without = |idx: usize| {
            let kept: Vec<Attr> = tag
                .attrs
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != idx)
                .map(|(_, a)| a.clone())
                .collect();
            build_tag(name, &kept)
        };
        let mut cloze = None;
        for (idx, a) in tag.attrs.iter().enumerate() {
            if tag.attrs[..idx].iter().any(|b| b.name == a.name) {
                self.issue(
                    a.offset,
                    ErrorCode::HtmlDuplicateAttribute,
                    format!("`{}` appears twice on <{name}>. Keep one.", a.name),
                    Some(without(idx)),
                );
                continue;
            }
            let value = a.value.clone().unwrap_or_default();
            let an = a.name.as_str();
            match an {
                "lang" => {
                    if let Err(s) = lang::check(&value) {
                        let fix = s.map(|s| {
                            let mut attrs = tag.attrs.clone();
                            attrs[idx].value = Some(s);
                            build_tag(name, &attrs)
                        });
                        self.issue(
                            a.offset,
                            ErrorCode::LanguageInvalid,
                            format!("`lang=\"{value}\"` is not a BCP 47 language tag such as `en`, `ja`, or `pt-BR`."),
                            fix,
                        );
                    }
                }
                "dir" => {
                    if Dir::parse(&value).is_none() {
                        self.issue(
                            a.offset,
                            ErrorCode::HtmlAttributeValue,
                            "`dir` must be `ltr`, `rtl`, or `auto`.",
                            None,
                        );
                    }
                }
                "title" => {
                    // On a cloze span, checked as the hint below.
                }
                "href" if name == "a" => self.check_href(tag, idx, &value),
                "start" if name == "ol" => self.int_attr(a, &value, None),
                "value" if name == "li" => self.int_attr(a, &value, None),
                "reversed" if name == "ol" => {
                    if !(value.is_empty() || value == "reversed") {
                        self.issue(
                            a.offset,
                            ErrorCode::HtmlAttributeValue,
                            "`reversed` is a boolean attribute; write it without a value.",
                            Some(without(idx).replacen('>', " reversed>", 1)),
                        );
                    }
                }
                "type" if name == "ol" => {
                    if ListType::parse(&value).is_none() {
                        self.issue(
                            a.offset,
                            ErrorCode::HtmlAttributeValue,
                            "`type` on <ol> must be `1`, `a`, `A`, `i`, or `I`.",
                            None,
                        );
                    }
                }
                "colspan" if name == "td" || name == "th" => {
                    self.int_attr(a, &value, Some(policy::COLSPAN))
                }
                "rowspan" if name == "td" || name == "th" => {
                    self.int_attr(a, &value, Some(policy::ROWSPAN))
                }
                "scope" if name == "td" || name == "th" => {
                    if Scope::parse(&value).is_none() {
                        self.issue(
                            a.offset,
                            ErrorCode::HtmlAttributeValue,
                            "`scope` must be `row`, `col`, `rowgroup`, or `colgroup`.",
                            None,
                        );
                    }
                }
                "data-language" if name == "code" => {
                    if !policy::is_code_language(&value) {
                        self.issue(
                            a.offset,
                            ErrorCode::HtmlAttributeValue,
                            "`data-language` names one programming language, such as `rust` or `c++`: up to 64 letters, digits, and `+#._-`.",
                            None,
                        );
                    }
                }
                "display" if name == "math" => {
                    if !matches!(value.as_str(), "block" | "inline") {
                        self.issue(
                            a.offset,
                            ErrorCode::HtmlAttributeValue,
                            "`display` on <math> must be `block` or `inline`.",
                            None,
                        );
                    }
                }
                "mathvariant" if is_mathml(name) => {
                    if !MATHVARIANTS.contains(&value.as_str()) {
                        self.issue(
                            a.offset,
                            ErrorCode::HtmlAttributeValue,
                            format!("`mathvariant` must be one of: {}.", MATHVARIANTS.join(", ")),
                            None,
                        );
                    }
                }
                "style" if name == "span" || name == "mark" => self.check_style(tag, idx, &value),
                "style" => {
                    let fixed = format!("{}<span {}>…</span>", without(idx), attr_text(a));
                    self.issue(
                        a.offset,
                        ErrorCode::HtmlStyleNotAllowed,
                        format!("`style` is allowed only on <span> and <mark>, not <{name}>. Wrap the text in a <span>."),
                        Some(fixed),
                    );
                }
                "data-cloze" => {
                    if !self.cloze_text {
                        self.issue(
                            a.offset,
                            ErrorCode::ClozeOutsideText,
                            "`data-cloze` is valid only in the `text` of a cloze note. Remove it, or make this a cloze note.",
                            Some(without(idx)),
                        );
                    } else if name != "span" {
                        self.issue(
                            a.offset,
                            ErrorCode::ClozeNotSpan,
                            format!(
                                "A cloze must be a <span>, not <{name}>. Put the span inside it."
                            ),
                            Some(format!("{}<span {}>…</span>", without(idx), attr_text(a))),
                        );
                    } else if self.cloze.is_some() {
                        self.issue(
                            a.offset,
                            ErrorCode::ClozeNested,
                            "A cloze span cannot contain another cloze span. Close the first cloze before starting the next.",
                            None,
                        );
                    } else {
                        if let Err(msg) = ids::check_id(&value) {
                            self.issue(
                                a.offset,
                                ErrorCode::ClozeInvalidId,
                                format!("Cloze ID `{value}` is invalid: {msg}"),
                                Some(format!("data-cloze=\"{}\"", ids::suggest_id(&value, "c1"))),
                            );
                        }
                        if let Some(t) = tag.attrs.iter().find(|t| t.name == "title") {
                            let v = t.value.clone().unwrap_or_default();
                            if v.trim().is_empty() {
                                let ti = tag
                                    .attrs
                                    .iter()
                                    .position(|x| x.name == "title")
                                    .unwrap_or(0);
                                self.out.issues.push(Issue {
                                    offset: t.offset,
                                    code: ErrorCode::ClozeEmptyHint,
                                    message: "A cloze hint (`title`) needs text. Remove `title` or write the hint."
                                        .into(),
                                    fix: Some(without(ti)),
                                });
                            }
                        }
                        cloze = Some(value.clone());
                    }
                }
                _ => self.attr_not_allowed(tag, idx),
            }
        }
        cloze
    }

    fn attr_not_allowed(&mut self, tag: &Tag, idx: usize) {
        let a = &tag.attrs[idx];
        let name = tag.name.as_str();
        let kept: Vec<Attr> = tag
            .attrs
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != idx)
            .map(|(_, a)| a.clone())
            .collect();
        let fix = Some(build_tag(name, &kept));
        let an = a.name.as_str();
        let (code, message) = if an == "class" {
            (
                ErrorCode::HtmlClassAttribute,
                "`class` is not allowed: decks have no CSS. Use <mark> for the key text, <strong> or <em> for emphasis, or `style=\"color: …\"` on <span> when color carries meaning.".to_string(),
            )
        } else if an.starts_with("on") {
            (
                ErrorCode::HtmlAttributeNotAllowed,
                format!("Event handlers such as `{an}` are not allowed."),
            )
        } else if an == "id" {
            (
                ErrorCode::HtmlAttributeNotAllowed,
                "`id` is not allowed in content. Notes have their own `id` field.".to_string(),
            )
        } else if an == "xmlns" && name == "math" {
            (
                ErrorCode::HtmlAttributeNotAllowed,
                "`xmlns` is not needed on <math> in HTML. Remove it.".to_string(),
            )
        } else if an == "href" {
            (
                ErrorCode::HtmlAttributeNotAllowed,
                format!("`href` is allowed only on <a>, not <{name}>."),
            )
        } else {
            (
                ErrorCode::HtmlAttributeNotAllowed,
                format!(
                    "`{an}` is not an allowed attribute on <{name}>.{}",
                    allowed_attrs_hint(name)
                ),
            )
        };
        self.issue(a.offset, code, message, fix);
    }

    fn int_attr(&mut self, a: &Attr, value: &str, range: Option<std::ops::RangeInclusive<i64>>) {
        let ok =
            policy::integer(value).is_some_and(|n| range.as_ref().is_none_or(|r| r.contains(&n)));
        if !ok {
            let range = range.map_or(String::new(), |r| {
                format!(" from {} to {}", r.start(), r.end())
            });
            self.issue(
                a.offset,
                ErrorCode::HtmlAttributeValue,
                format!("`{}` must be an integer{range}.", a.name),
                None,
            );
        }
    }

    fn check_href(&mut self, tag: &Tag, idx: usize, value: &str) {
        let a = &tag.attrs[idx];
        if policy::is_link(value) {
            return;
        }
        let lower = value.to_ascii_lowercase();
        let suggestion = if let Some(rest) = value.strip_prefix("//") {
            Some(format!("https://{rest}"))
        } else if lower.starts_with("www.") {
            Some(format!("https://{value}"))
        } else if value.contains('@') && !value.contains(':') && !value.contains('/') {
            Some(format!("mailto:{value}"))
        } else {
            None
        };
        let message = if lower.trim_start().starts_with("javascript:") {
            "`javascript:` links are not allowed. Links must use absolute `https:`, `http:`, or `mailto:` URLs.".to_string()
        } else if lower.starts_with("data:") {
            "`data:` URLs are not allowed. Links must use absolute `https:`, `http:`, or `mailto:` URLs.".to_string()
        } else {
            format!("Link `{value}` must be an absolute `https:`, `http:`, or `mailto:` URL.")
        };
        let fix = suggestion.map(|s| {
            let mut attrs = tag.attrs.clone();
            attrs[idx].value = Some(s);
            build_tag("a", &attrs)
        });
        self.issue(a.offset, ErrorCode::HtmlLinkScheme, message, fix);
    }

    fn check_style(&mut self, tag: &Tag, idx: usize, value: &str) {
        let a = &tag.attrs[idx];
        let mut seen: Vec<&str> = Vec::new();
        let mut fixed: Vec<String> = Vec::new();
        let mut issues: Vec<(ErrorCode, String)> = Vec::new();
        let mut element_hint: Option<&str> = None;
        let decls: Vec<&str> = value.split(';').map(str::trim).collect();
        let non_empty = decls.iter().filter(|d| !d.is_empty()).count();
        if non_empty == 0 {
            issues.push((
                ErrorCode::HtmlStyleSyntax,
                "`style` is empty. Remove it.".into(),
            ));
        }
        for decl in decls.into_iter().filter(|d| !d.is_empty()) {
            let Some((prop, val)) = decl.split_once(':') else {
                issues.push((
                    ErrorCode::HtmlStyleSyntax,
                    format!("`{decl}` is not a CSS declaration. Write `color: blue`."),
                ));
                continue;
            };
            let prop = prop.trim();
            let val = val.trim();
            match prop {
                "color" | "background-color" => {
                    if seen.contains(&prop) {
                        issues.push((
                            ErrorCode::HtmlStyleDuplicate,
                            format!("`{prop}` is set twice in one `style`. Set it once."),
                        ));
                        continue;
                    }
                    seen.push(if prop == "color" {
                        "color"
                    } else {
                        "background-color"
                    });
                    if ColorName::parse(val).is_some() {
                        fixed.push(format!("{prop}: {val}"));
                    } else {
                        let near = nearest_color(val);
                        let msg = if val.to_ascii_lowercase().contains("!important") {
                            "`!important` is not allowed in `style`.".to_string()
                        } else {
                            format!(
                                "Color `{val}` is outside the palette. Use one of: {}.",
                                palette()
                            )
                        };
                        issues.push((ErrorCode::HtmlStyleColor, msg));
                        fixed.push(format!("{prop}: {near}"));
                    }
                }
                other => {
                    let lower_val = val.to_ascii_lowercase();
                    let (hint, alt): (String, Option<&str>) =
                        match other.to_ascii_lowercase().as_str() {
                            "font-weight"
                                if lower_val.contains("bold") || lower_val.starts_with('7') =>
                            {
                                (" Use <strong> for emphasis.".into(), Some("strong"))
                            }
                            "font-style" if lower_val == "italic" => {
                                (" Use <em> for emphasis.".into(), Some("em"))
                            }
                            "text-decoration" if lower_val.contains("underline") => {
                                (" Use <u>.".into(), Some("u"))
                            }
                            "text-decoration" if lower_val.contains("line-through") => {
                                (" Use <s>.".into(), Some("s"))
                            }
                            "background" | "colour" | "background-colour" | "bg-color"
                            | "font-color" => (" Use `color` or `background-color`.".into(), None),
                            "color " | "Color" => (" Property names are lowercase.".into(), None),
                            _ => (String::new(), None),
                        };
                    if other.eq_ignore_ascii_case("color")
                        || other.eq_ignore_ascii_case("background-color")
                    {
                        issues.push((
                            ErrorCode::HtmlStyleProperty,
                            format!(
                                "Write the property `{}` in lowercase.",
                                other.to_ascii_lowercase()
                            ),
                        ));
                        fixed.push(format!("{}: {val}", other.to_ascii_lowercase()));
                        continue;
                    }
                    if other == "background" && ColorName::parse(val).is_some() {
                        fixed.push(format!("background-color: {val}"));
                    }
                    element_hint = element_hint.or(alt);
                    issues.push((
                        ErrorCode::HtmlStyleProperty,
                        format!("`style` may set only `color` and `background-color`, not `{other}`.{hint}"),
                    ));
                }
            }
        }
        if issues.is_empty() {
            return;
        }
        let mut attrs = tag.attrs.clone();
        let fix = if fixed.is_empty() {
            attrs.remove(idx);
            match element_hint {
                Some(e) => format!("<{e}>…</{e}>"),
                None => build_tag(&tag.name, &attrs),
            }
        } else {
            attrs[idx].value = Some(fixed.join("; "));
            build_tag(&tag.name, &attrs)
        };
        for (code, message) in issues {
            self.issue(a.offset, code, message, Some(fix.clone()));
        }
    }
}

fn allowed_attrs_hint(name: &str) -> String {
    let mut list = vec!["lang", "dir", "title"];
    match name {
        "a" => list.push("href"),
        "ol" => list.extend(["start", "reversed", "type"]),
        "li" => list.push("value"),
        "th" | "td" => list.extend(["colspan", "rowspan", "scope"]),
        "code" => list.push("data-language"),
        "math" => list.extend(["display", "mathvariant"]),
        "span" => list.extend(["style", "data-cloze"]),
        "mark" => list.push("style"),
        n if is_mathml(n) => list.push("mathvariant"),
        _ => {}
    }
    format!(" Allowed on <{name}>: {}.", list.join(", "))
}

fn decode_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        let tail = &rest[p..];
        if let Some(semi) = tail.find(';') {
            let candidate = &tail[..=semi];
            let body = &candidate[1..semi];
            let decoded = if let Some(num) = body.strip_prefix('#') {
                let n = if let Some(h) = num.strip_prefix(['x', 'X']) {
                    u32::from_str_radix(h, 16).ok()
                } else {
                    num.parse().ok()
                };
                n.and_then(char::from_u32).map(|c| c.to_string())
            } else {
                entities().get(candidate).map(|s| (*s).to_string())
            };
            if let Some(d) = decoded {
                out.push_str(&d);
                rest = &tail[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

/// Maps any CSS color to the nearest palette name.
pub(crate) fn nearest_color(value: &str) -> &'static str {
    let v = value.trim().to_ascii_lowercase();
    let v = v.trim_end_matches("!important").trim();
    if let Some(c) = ColorName::parse(v) {
        return c.as_str();
    }
    let named: &[(&str, &str)] = &[
        ("grey", "gray"),
        ("pink", "red"),
        ("crimson", "red"),
        ("maroon", "red"),
        ("darkred", "red"),
        ("brown", "orange"),
        ("gold", "yellow"),
        ("amber", "orange"),
        ("lime", "green"),
        ("olive", "green"),
        ("teal", "green"),
        ("darkgreen", "green"),
        ("navy", "blue"),
        ("cyan", "blue"),
        ("aqua", "blue"),
        ("skyblue", "blue"),
        ("lightblue", "blue"),
        ("darkblue", "blue"),
        ("violet", "purple"),
        ("magenta", "purple"),
        ("fuchsia", "purple"),
        ("indigo", "purple"),
        ("lavender", "purple"),
        ("black", "gray"),
        ("white", "gray"),
        ("silver", "gray"),
        ("lightgray", "gray"),
        ("darkgray", "gray"),
        ("lightgrey", "gray"),
        ("darkgrey", "gray"),
    ];
    if let Some((_, c)) = named.iter().find(|(n, _)| *n == v) {
        return c;
    }
    let rgb = parse_rgb(v);
    let Some((r, g, b)) = rgb else { return "blue" };
    let (r, g, b) = (r / 255.0, g / 255.0, b / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if delta < 0.15 {
        return "gray";
    }
    let hue = if max == r {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    match hue {
        h if !(15.0..330.0).contains(&h) => "red",
        h if h < 45.0 => "orange",
        h if h < 70.0 => "yellow",
        h if h < 170.0 => "green",
        h if h < 260.0 => "blue",
        _ => "purple",
    }
}

fn parse_rgb(v: &str) -> Option<(f64, f64, f64)> {
    if let Some(hex) = v.strip_prefix('#') {
        let full: String = match hex.len() {
            3 | 4 => hex.chars().take(3).flat_map(|c| [c, c]).collect(),
            6 | 8 => hex.get(..6)?.to_string(),
            _ => return None,
        };
        let n = u32::from_str_radix(&full, 16).ok()?;
        return Some((
            f64::from(n >> 16 & 255),
            f64::from(n >> 8 & 255),
            f64::from(n & 255),
        ));
    }
    let inner = v
        .strip_prefix("rgba(")
        .or_else(|| v.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let parts: Vec<f64> = inner
        .split([',', ' ', '/'])
        .filter(|s| !s.is_empty())
        .take(3)
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    (parts.len() == 3).then(|| (parts[0], parts[1], parts[2]))
}

/// Checks one HTML string. `cloze_text` is true only for the `html` of a
/// cloze note's `text`, where `data-cloze` spans are allowed.
pub(crate) fn check(src: &str, cloze_text: bool) -> Checked {
    let mut c = Checker {
        src,
        cloze_text,
        out: Checked::default(),
        stack: Vec::new(),
        cloze: None,
        closed_early: HashMap::new(),
        open: HashMap::new(),
        too_deep: false,
        too_many_attrs: false,
    };
    c.run();
    // A browser parser takes time quadratic in the nesting depth and in the
    // attributes of a tag, and such markup is invalid anyway: skip it.
    if c.too_deep || c.too_many_attrs {
        return c.out;
    }
    let parsed = inza_html::parse_checked(src, cloze_text);
    // The tokenizer reports the usual mistakes with a position and a fix.
    // What it misses, the browser parser catches.
    if c.out.issues.is_empty() {
        if parsed.too_deep {
            c.issue(
                0,
                ErrorCode::HtmlTooDeep,
                format!("Elements nest more than {MAX_DEPTH} deep. Flatten the markup."),
                None,
            );
        } else if parsed.parse_error {
            c.issue(
                0,
                ErrorCode::HtmlParsesDifferently,
                "A browser reads this HTML differently from how it is written. Close every element inside its parent, put block elements such as <div>, <ul>, and <table> outside <p> and inline elements, and keep table parts inside <table>.",
                None,
            );
        }
    }
    c.out.clozes = clozes(&parsed.nodes);
    c.out
}

/// The cloze spans of a sanitized tree, in document order.
fn clozes(nodes: &[Node]) -> Vec<ClozeSpan> {
    fn walk(nodes: &[Node], out: &mut Vec<ClozeSpan>) {
        for node in nodes {
            let Node::Element(el) = node else { continue };
            match &el.attrs.cloze {
                Some(id) => out.push(ClozeSpan {
                    id: id.clone(),
                    hint: el.attrs.title.clone(),
                    answer_html: inza_html::to_html(&el.children),
                    answer_text: answer_text(&el.children),
                }),
                None => walk(&el.children, out),
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, &mut out);
    out
}

/// The text of a cloze answer: without tags, `rt` and `rp` left out, each
/// `br` a space, whitespace collapsed.
fn answer_text(nodes: &[Node]) -> String {
    fn walk(nodes: &[Node], out: &mut String) {
        for node in nodes {
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Element(el) if el.is("rt") || el.is("rp") => {}
                Node::Element(el) if el.is("br") => out.push(' '),
                Node::Element(el) => walk(&el.children, out),
            }
        }
    }
    let mut text = String::new();
    walk(nodes, &mut text);
    text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

/// Lists the cloze spans in one HTML string, in document order, as the
/// renderer finds them. Spans with invalid IDs are left out.
pub fn cloze_spans(html: &str) -> Vec<ClozeSpan> {
    clozes(&inza_html::parse(html, true))
}
