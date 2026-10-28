//! The sanitizer: parses an HTML fragment with a real HTML parser and keeps
//! only the allowlist of DECK_DESIGN §6. Import already validated the HTML;
//! this runs again before rendering and drops anything outside the allowlist.

use std::cell::RefCell;
use std::rc::Rc;

use html5ever::tendril::TendrilSink;
use html5ever::{ParseOpts, QualName, local_name, ns, parse_fragment};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use crate::color::ColorName;

/// Source nesting deeper than this keeps only its text. It bounds recursion
/// in every later pass.
const MAX_DEPTH: usize = 64;

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";

const HTML_ELEMENTS: &[&str] = &[
    "p",
    "br",
    "hr",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "div",
    "span",
    "blockquote",
    "pre",
    "code",
    "strong",
    "b",
    "em",
    "i",
    "u",
    "s",
    "ins",
    "del",
    "mark",
    "small",
    "sub",
    "sup",
    "kbd",
    "samp",
    "var",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "table",
    "caption",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
    "a",
    "ruby",
    "rt",
    "rp",
];

const MATHML_ELEMENTS: &[&str] = &[
    "math",
    "mrow",
    "mi",
    "mn",
    "mo",
    "mtext",
    "mspace",
    "mfrac",
    "msqrt",
    "mroot",
    "msub",
    "msup",
    "msubsup",
    "munder",
    "mover",
    "munderover",
    "mtable",
    "mtr",
    "mtd",
    "mpadded",
    "mphantom",
];

/// HTML elements whose content is dropped with them. Other elements outside
/// the allowlist are removed but keep their content.
const HTML_DROP_CONTENT: &[&str] = &[
    "script",
    "style",
    "template",
    "iframe",
    "frame",
    "frameset",
    "object",
    "embed",
    "noscript",
    "noembed",
    "noframes",
    "textarea",
    "select",
    "option",
    "optgroup",
    "datalist",
    "title",
    "head",
    "xmp",
    "plaintext",
    "img",
    "image",
    "audio",
    "video",
    "picture",
    "source",
    "track",
    "canvas",
    "map",
    "applet",
    "param",
    "input",
    "button",
    "link",
    "meta",
    "base",
    "dialog",
];

const MATHML_DROP_CONTENT: &[&str] = &["annotation", "annotation-xml", "mglyph", "malignmark"];

const MATHVARIANTS: &[&str] = &[
    "normal",
    "bold",
    "italic",
    "bold-italic",
    "double-struck",
    "bold-fraktur",
    "script",
    "bold-script",
    "fraktur",
    "sans-serif",
    "bold-sans-serif",
    "sans-serif-italic",
    "sans-serif-bold-italic",
    "monospace",
    "initial",
    "tailed",
    "looped",
    "stretched",
];

/// A node of sanitized HTML.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SafeNode {
    Text(String),
    Element(SafeElement),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SafeElement {
    pub name: &'static str,
    /// A MathML element.
    pub math: bool,
    /// Allowed attributes with normalized values, in source order.
    pub attrs: Vec<(&'static str, String)>,
    pub children: Vec<SafeNode>,
}

impl SafeElement {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn is(&self, name: &str) -> bool {
        !self.math && self.name == name
    }
}

/// Parses and sanitizes an HTML fragment. `allow_cloze` keeps `data-cloze`
/// on `span` (only for the `text` of a cloze note).
pub(crate) fn sanitize(html: &str, allow_cloze: bool) -> Vec<SafeNode> {
    let dom = parse_fragment(
        RcDom::default(),
        ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("body")),
        Vec::new(),
        false,
    )
    .one(html);
    let document = dom.document.children.borrow();
    // A fragment parses into a synthetic `html` element.
    let Some(root) = document.first() else {
        return Vec::new();
    };
    let mut cleaner = Cleaner {
        allow_cloze,
        in_cloze: false,
    };
    let mut out = Vec::new();
    cleaner.children(root, 0, &mut out);
    out
}

/// Sanitizes an HTML fragment and returns it as an HTML string, for web.
///
/// `allow_cloze` keeps `data-cloze` on `span`; pass `true` only for the `text`
/// of a cloze note. The output contains only allowlisted elements and
/// attributes, normalized `style` values, and escaped text.
pub fn sanitize_html(html: &str, allow_cloze: bool) -> String {
    let mut out = String::new();
    serialize(&sanitize(html, allow_cloze), &mut out);
    out
}

struct Cleaner {
    allow_cloze: bool,
    in_cloze: bool,
}

impl Cleaner {
    fn children(&mut self, node: &Handle, depth: usize, out: &mut Vec<SafeNode>) {
        for child in node.children.borrow().iter() {
            self.node(child, depth + 1, out);
        }
    }

    fn node(&mut self, node: &Handle, depth: usize, out: &mut Vec<SafeNode>) {
        match &node.data {
            NodeData::Text { contents } => push_text(out, &contents.borrow()),
            NodeData::Element { name, attrs, .. } => {
                if depth > MAX_DEPTH {
                    let mut text = String::new();
                    deep_text(node, &mut text);
                    push_text(out, &text);
                    return;
                }
                let ns: &str = &name.ns;
                let local: &str = &name.local;
                let (allowed, drop_content) = match ns {
                    HTML_NS => (
                        HTML_ELEMENTS.iter().find(|n| **n == local),
                        HTML_DROP_CONTENT.contains(&local),
                    ),
                    MATHML_NS => (
                        MATHML_ELEMENTS.iter().find(|n| **n == local),
                        MATHML_DROP_CONTENT.contains(&local),
                    ),
                    // SVG and anything else: dropped with its content.
                    _ => (None, true),
                };
                if drop_content {
                    return;
                }
                let Some(&tag) = allowed else {
                    self.children(node, depth, out);
                    return;
                };
                let math = ns == MATHML_NS;
                let mut clean = Vec::new();
                let mut is_cloze = false;
                for attr in attrs.borrow().iter() {
                    if !attr.name.ns.is_empty() {
                        continue;
                    }
                    let Some((attr_name, value)) =
                        self.attribute(tag, math, &attr.name.local, &attr.value)
                    else {
                        continue;
                    };
                    if attr_name == "data-cloze" {
                        is_cloze = true;
                    }
                    clean.push((attr_name, value));
                }
                let was_in_cloze = self.in_cloze;
                self.in_cloze |= is_cloze;
                let mut children = Vec::new();
                self.children(node, depth, &mut children);
                self.in_cloze = was_in_cloze;
                out.push(SafeNode::Element(SafeElement {
                    name: tag,
                    math,
                    attrs: clean,
                    children,
                }));
            }
            // Comments, doctypes, processing instructions.
            _ => {}
        }
    }

    /// Returns the attribute with a normalized value, or `None` to drop it.
    fn attribute(
        &self,
        tag: &str,
        math: bool,
        name: &str,
        value: &str,
    ) -> Option<(&'static str, String)> {
        let html = !math;
        match name {
            "lang" => valid_lang(value).then(|| ("lang", value.to_string())),
            "dir" => {
                let dir = value.trim().to_ascii_lowercase();
                matches!(dir.as_str(), "ltr" | "rtl" | "auto").then_some(("dir", dir))
            }
            "title" => Some(("title", value.to_string())),
            "href" if html && tag == "a" => valid_href(value).map(|href| ("href", href)),
            "start" if html && tag == "ol" => parse_int(value).map(|n| ("start", n.to_string())),
            "reversed" if html && tag == "ol" => Some(("reversed", String::new())),
            "type" if html && tag == "ol" => {
                let t = value.trim();
                matches!(t, "1" | "a" | "A" | "i" | "I").then(|| ("type", t.to_string()))
            }
            "value" if html && tag == "li" => parse_int(value).map(|n| ("value", n.to_string())),
            "colspan" if html && matches!(tag, "th" | "td") => parse_int(value)
                .filter(|n| (1..=1000).contains(n))
                .map(|n| ("colspan", n.to_string())),
            "rowspan" if html && matches!(tag, "th" | "td") => parse_int(value)
                .filter(|n| (0..=65534).contains(n))
                .map(|n| ("rowspan", n.to_string())),
            "scope" if html && matches!(tag, "th" | "td") => {
                let scope = value.trim().to_ascii_lowercase();
                matches!(scope.as_str(), "row" | "col" | "rowgroup" | "colgroup")
                    .then_some(("scope", scope))
            }
            "data-language" if html && tag == "code" => {
                let lang = value.trim();
                let ok = !lang.is_empty()
                    && lang.len() <= 64
                    && lang
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "+#._-".contains(c));
                ok.then(|| ("data-language", lang.to_string()))
            }
            "display" if math && tag == "math" => {
                let display = value.trim().to_ascii_lowercase();
                matches!(display.as_str(), "block" | "inline").then_some(("display", display))
            }
            "mathvariant" if math => {
                let variant = value.trim();
                MATHVARIANTS
                    .contains(&variant)
                    .then(|| ("mathvariant", variant.to_string()))
            }
            "data-cloze" if html && tag == "span" && self.allow_cloze && !self.in_cloze => {
                valid_id(value).then(|| ("data-cloze", value.to_string()))
            }
            "style" if html && matches!(tag, "span" | "mark") => {
                clean_style(value).map(|style| ("style", style))
            }
            _ => None,
        }
    }
}

fn push_text(out: &mut Vec<SafeNode>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(SafeNode::Text(last)) = out.last_mut() {
        last.push_str(text);
    } else {
        out.push(SafeNode::Text(text.to_string()));
    }
}

/// Text of a subtree, without recursion, skipping content that is always
/// dropped.
fn deep_text(node: &Handle, out: &mut String) {
    let mut stack: Vec<Handle> = vec![Rc::clone(node)];
    while let Some(node) = stack.pop() {
        match &node.data {
            NodeData::Text { contents } => out.push_str(&contents.borrow()),
            NodeData::Element { name, .. } => {
                let local: &str = &name.local;
                let ns: &str = &name.ns;
                let dropped = match ns {
                    HTML_NS => HTML_DROP_CONTENT.contains(&local) || local == "rp",
                    MATHML_NS => MATHML_DROP_CONTENT.contains(&local),
                    _ => true,
                };
                if !dropped {
                    let children: &RefCell<Vec<Handle>> = &node.children;
                    stack.extend(children.borrow().iter().rev().cloned());
                }
            }
            _ => {}
        }
    }
}

fn parse_int(value: &str) -> Option<i64> {
    let value = value.trim();
    if value.is_empty() || value.len() > 12 {
        return None;
    }
    value.parse().ok()
}

fn valid_lang(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 35
        && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !value.starts_with('-')
        && !value.ends_with('-')
}

/// An ID (DECK_DESIGN §5): no whitespace, control characters, `:`, `{`, `}`.
pub(crate) fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, ':' | '{' | '}'))
}

/// Absolute `https:`, `http:`, or `mailto:` URLs only.
fn valid_href(value: &str) -> Option<String> {
    let href = value.trim();
    if href.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let lower = href.to_ascii_lowercase();
    let rest = ["https://", "http://", "mailto:"]
        .iter()
        .find_map(|scheme| lower.strip_prefix(scheme))?;
    // A host (or an address) is required.
    let host_start = rest.chars().next()?;
    if matches!(host_start, '/' | '?' | '#') {
        return None;
    }
    Some(href.to_string())
}

/// Keeps the valid `color` and `background-color` declarations, each at most
/// once, and writes them in a normal form.
fn clean_style(value: &str) -> Option<String> {
    let mut color = None;
    let mut background = None;
    for declaration in value.split(';') {
        let declaration = declaration.trim();
        if declaration.is_empty() {
            continue;
        }
        let Some((property, value)) = declaration.split_once(':') else {
            continue;
        };
        let Some(name) = ColorName::parse(value.trim()) else {
            continue;
        };
        match property.trim().to_ascii_lowercase().as_str() {
            "color" if color.is_none() => color = Some(name),
            "background-color" if background.is_none() => background = Some(name),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(color) = color {
        out.push(format!("color: {}", color.as_str()));
    }
    if let Some(background) = background {
        out.push(format!("background-color: {}", background.as_str()));
    }
    (!out.is_empty()).then(|| out.join("; "))
}

/// Parses a sanitized `style` value back into its colors.
pub(crate) fn style_colors(style: &str) -> (Option<ColorName>, Option<ColorName>) {
    let mut color = None;
    let mut background = None;
    for declaration in style.split(';') {
        if let Some((property, value)) = declaration.split_once(':') {
            match property.trim() {
                "color" => color = ColorName::parse(value.trim()),
                "background-color" => background = ColorName::parse(value.trim()),
                _ => {}
            }
        }
    }
    (color, background)
}

pub(crate) fn serialize(nodes: &[SafeNode], out: &mut String) {
    for node in nodes {
        match node {
            SafeNode::Text(text) => escape(text, false, out),
            SafeNode::Element(element) => serialize_element(element, out),
        }
    }
}

pub(crate) fn serialize_element(element: &SafeElement, out: &mut String) {
    out.push('<');
    out.push_str(element.name);
    for (name, value) in &element.attrs {
        out.push(' ');
        out.push_str(name);
        if *name == "reversed" {
            continue;
        }
        out.push_str("=\"");
        escape(value, true, out);
        out.push('"');
    }
    out.push('>');
    if !element.math && matches!(element.name, "br" | "hr") {
        return;
    }
    serialize(&element.children, out);
    out.push_str("</");
    out.push_str(element.name);
    out.push('>');
}

fn escape(text: &str, attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attribute => out.push_str("&quot;"),
            '<' if !attribute => out.push_str("&lt;"),
            '>' if !attribute => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize_html;

    fn clean(html: &str) -> String {
        sanitize_html(html, false)
    }

    #[test]
    fn keeps_allowed_markup() {
        assert_eq!(
            clean("<p>a <strong>b</strong> <em lang=\"ja\">c</em></p>"),
            "<p>a <strong>b</strong> <em lang=\"ja\">c</em></p>"
        );
        assert_eq!(
            clean("plain &amp; &lt;text&gt;"),
            "plain &amp; &lt;text&gt;"
        );
        assert_eq!(clean("a<br>b<hr>"), "a<br>b<hr>");
    }

    #[test]
    fn drops_scripts_and_handlers() {
        assert_eq!(clean("<script>alert(1)</script>x"), "x");
        assert_eq!(
            clean("<p onclick=\"x()\" class=\"c\" id=\"i\">y</p>"),
            "<p>y</p>"
        );
        assert_eq!(clean("<img src=x onerror=alert(1)>z"), "z");
        assert_eq!(clean("<style>p{}</style><iframe src=x>t</iframe>k"), "k");
        assert_eq!(
            clean("<svg><script>alert(1)</script><text>s</text></svg>v"),
            "v"
        );
        assert_eq!(clean("<!-- c --><font color=red>f</font>"), "f");
        assert_eq!(clean("<template><b>t</b></template>u"), "u");
        assert_eq!(clean("<noscript><b>n</b></noscript>w"), "w");
    }

    #[test]
    fn links() {
        assert_eq!(
            clean("<a href=\"https://example.com/a?b=1&amp;c\">l</a>"),
            "<a href=\"https://example.com/a?b=1&amp;c\">l</a>"
        );
        assert_eq!(
            clean("<a href=\"mailto:a@b.c\">m</a>"),
            "<a href=\"mailto:a@b.c\">m</a>"
        );
        for bad in [
            "javascript:alert(1)",
            " JaVaScRiPt:alert(1)",
            "java\nscript:alert(1)",
            "data:text/html,x",
            "/relative",
            "//example.com",
            "https:///x",
            "ftp://x.y",
            "vbscript:x",
        ] {
            let html = format!("<a href=\"{bad}\">l</a>");
            assert_eq!(clean(&html), "<a>l</a>", "{bad}");
        }
    }

    #[test]
    fn styles() {
        assert_eq!(
            clean("<span style=\"color: blue\">der</span>"),
            "<span style=\"color: blue\">der</span>"
        );
        assert_eq!(
            clean("<mark style=\"BACKGROUND-COLOR:Yellow;color:red;\">m</mark>"),
            "<mark style=\"color: red; background-color: yellow\">m</mark>"
        );
        assert_eq!(
            clean("<span style=\"color: #f00; font-size: 99px\">s</span>"),
            "<span>s</span>"
        );
        assert_eq!(
            clean("<span style=\"color: red; color: blue\">s</span>"),
            "<span style=\"color: red\">s</span>"
        );
        assert_eq!(
            clean("<span style=\"background: url(javascript:x)\">s</span>"),
            "<span>s</span>"
        );
        assert_eq!(clean("<p style=\"color: red\">p</p>"), "<p>p</p>");
    }

    #[test]
    fn cloze_only_when_allowed() {
        let html = "<span data-cloze=\"c1\" title=\"city\">Paris</span>";
        assert_eq!(sanitize_html(html, true), html);
        assert_eq!(
            sanitize_html(html, false),
            "<span title=\"city\">Paris</span>"
        );
        assert_eq!(
            sanitize_html(
                "<span data-cloze=\"c1\">a<span data-cloze=\"c2\">b</span></span>",
                true
            ),
            "<span data-cloze=\"c1\">a<span>b</span></span>"
        );
        assert_eq!(
            sanitize_html(
                "<b data-cloze=\"c1\">x</b><span data-cloze=\"a:b\">y</span>",
                true
            ),
            "<b>x</b><span>y</span>"
        );
    }

    #[test]
    fn mathml() {
        assert_eq!(
            clean(
                "<math display=\"block\" onload=\"x\"><mi mathvariant=\"bold\">x</mi><semantics><mn>2</mn><annotation encoding=\"TeX\">2</annotation></semantics></math>"
            ),
            "<math display=\"block\"><mi mathvariant=\"bold\">x</mi><mn>2</mn></math>"
        );
        assert_eq!(
            clean(
                "<math><mi>x</mi><annotation-xml encoding=\"text/html\"><script>1</script></annotation-xml></math>"
            ),
            "<math><mi>x</mi></math>"
        );
        // MathML names outside `math` are not MathML.
        assert_eq!(clean("<mi>x</mi>"), "x");
    }

    #[test]
    fn list_and_table_attributes() {
        assert_eq!(
            clean("<ol start=\"3\" reversed type=\"a\" class=\"x\"><li value=\"7\">a</li></ol>"),
            "<ol start=\"3\" reversed type=\"a\"><li value=\"7\">a</li></ol>"
        );
        assert_eq!(
            clean("<ol type=\"disc\" start=\"x\"><li>a</li></ol>"),
            "<ol><li>a</li></ol>"
        );
        assert_eq!(
            clean(
                "<table><tr><th scope=\"col\" colspan=\"2\" rowspan=\"0\" width=\"9\">h</th></tr></table>"
            ),
            "<table><tbody><tr><th scope=\"col\" colspan=\"2\" rowspan=\"0\">h</th></tr></tbody></table>"
        );
    }

    #[test]
    fn deep_nesting_is_bounded() {
        let html = "<div>".repeat(20_000) + "deep" + &"</div>".repeat(20_000);
        let out = clean(&html);
        assert!(out.contains("deep"));
        assert!(out.matches("<div>").count() <= super::MAX_DEPTH);
    }

    #[test]
    fn full_documents_become_fragments() {
        assert_eq!(
            clean("<!DOCTYPE html><html><head><title>t</title></head><body><p>b</p></body></html>"),
            "<p>b</p>"
        );
    }

    #[test]
    fn attribute_escaping() {
        assert_eq!(
            clean("<span title='a\"b&lt;'>x</span>"),
            "<span title=\"a&quot;b<\">x</span>"
        );
    }
}
