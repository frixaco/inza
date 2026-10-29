//! The sanitized tree: only allowed elements, with typed attribute values.

use crate::policy::{ColorName, Dir, ListType, Scope};

/// A node of sanitized content.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Text(String),
    Element(Element),
}

/// An allowed element.
#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    /// The element name from [`crate::HTML_ELEMENTS`] or
    /// [`crate::MATHML_ELEMENTS`].
    pub name: &'static str,
    /// A MathML element (inside `math`).
    pub math: bool,
    pub attrs: Box<Attrs>,
    pub children: Vec<Node>,
}

impl Element {
    /// True for the HTML element `name`.
    pub fn is(&self, name: &str) -> bool {
        !self.math && self.name == name
    }
}

/// The allowed attributes, each with a valid value. An attribute that is
/// not allowed on its element is always `None` (or `false`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Attrs {
    pub lang: Option<String>,
    pub dir: Option<Dir>,
    pub title: Option<String>,
    /// `a`.
    pub href: Option<String>,
    /// `ol`.
    pub start: Option<i64>,
    /// `ol`.
    pub reversed: bool,
    /// `ol`.
    pub list_type: Option<ListType>,
    /// `li`.
    pub value: Option<i64>,
    /// `th`, `td`.
    pub colspan: Option<u32>,
    /// `th`, `td`.
    pub rowspan: Option<u32>,
    /// `th`, `td`.
    pub scope: Option<Scope>,
    /// `data-language` on `code`.
    pub code_language: Option<String>,
    /// `display="block"` on `math`.
    pub display_block: bool,
    /// MathML elements.
    pub mathvariant: Option<&'static str>,
    /// `data-cloze` on `span`, only in the `text` of a cloze note.
    pub cloze: Option<String>,
    /// `color` in `style` on `span` and `mark`.
    pub color: Option<ColorName>,
    /// `background-color` in `style` on `span` and `mark`.
    pub background: Option<ColorName>,
}

/// The cloze IDs of a tree, in order of first appearance.
pub fn cloze_ids(nodes: &[Node]) -> Vec<String> {
    fn walk(nodes: &[Node], out: &mut Vec<String>) {
        for node in nodes {
            if let Node::Element(el) = node {
                if let Some(id) = &el.attrs.cloze
                    && !out.contains(id)
                {
                    out.push(id.clone());
                }
                walk(&el.children, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, &mut out);
    out
}

/// The tree as HTML (web renders it in the DOM). Text and attribute values
/// are escaped, so the result parses back to the same tree, also as XML
/// inside `math`.
pub fn to_html(nodes: &[Node]) -> String {
    let mut out = String::new();
    write_nodes(nodes, &mut out);
    out
}

/// One element as HTML.
pub fn element_html(el: &Element) -> String {
    let mut out = String::new();
    write_element(el, &mut out);
    out
}

fn write_nodes(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) => escape(text, out),
            Node::Element(el) => write_element(el, out),
        }
    }
}

fn write_element(el: &Element, out: &mut String) {
    let a = &el.attrs;
    out.push('<');
    out.push_str(el.name);
    let mut attr = |name: &str, value: &str| {
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        escape(value, out);
        out.push('"');
    };
    if let Some(v) = &a.lang {
        attr("lang", v);
    }
    if let Some(v) = a.dir {
        attr("dir", v.as_str());
    }
    if let Some(v) = &a.title {
        attr("title", v);
    }
    if let Some(v) = &a.href {
        attr("href", v);
    }
    if let Some(v) = a.start {
        attr("start", &v.to_string());
    }
    if let Some(v) = a.list_type {
        attr("type", v.as_str());
    }
    if let Some(v) = a.value {
        attr("value", &v.to_string());
    }
    if let Some(v) = a.colspan {
        attr("colspan", &v.to_string());
    }
    if let Some(v) = a.rowspan {
        attr("rowspan", &v.to_string());
    }
    if let Some(v) = a.scope {
        attr("scope", v.as_str());
    }
    if let Some(v) = &a.code_language {
        attr("data-language", v);
    }
    if a.display_block {
        attr("display", "block");
    }
    if let Some(v) = a.mathvariant {
        attr("mathvariant", v);
    }
    if let Some(v) = &a.cloze {
        attr("data-cloze", v);
    }
    let style: Vec<String> = [("color", a.color), ("background-color", a.background)]
        .into_iter()
        .filter_map(|(p, c)| c.map(|c| format!("{p}: {}", c.as_str())))
        .collect();
    if !style.is_empty() {
        attr("style", &style.join("; "));
    }
    if a.reversed {
        out.push_str(" reversed");
    }
    if !el.math && matches!(el.name, "br" | "hr") {
        out.push('>');
        return;
    }
    out.push('>');
    // The parser drops one newline right after `<pre>`, so a newline that
    // starts the content needs another one before it.
    if el.is("pre")
        && let Some(Node::Text(text)) = el.children.first()
        && text.starts_with('\n')
    {
        out.push('\n');
    }
    write_nodes(&el.children, out);
    out.push_str("</");
    out.push_str(el.name);
    out.push('>');
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\u{a0}' => out.push_str("&#160;"),
            // The parser reads a raw carriage return as a newline.
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}
