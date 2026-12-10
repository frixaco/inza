//! A small, strict XML parser that builds the MathML element tree.
//!
//! It accepts elements, attributes, text, character references, the five XML
//! entities and a few common MathML named entities, comments, processing
//! instructions, a doctype, and CDATA. It never panics; malformed input is a
//! [`MathError::Parse`].

use crate::MathError;

/// Deepest element nesting accepted. Layout recursion follows the tree, so
/// this also bounds the layout stack.
const MAX_DEPTH: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Math,
    Mrow,
    Mi,
    Mn,
    Mo,
    Mtext,
    Mspace,
    Mfrac,
    Msqrt,
    Mroot,
    Msub,
    Msup,
    Msubsup,
    Munder,
    Mover,
    Munderover,
    Mtable,
    Mtr,
    Mtd,
    Mpadded,
    Mphantom,
    /// Any other element; laid out like `mrow`.
    Unknown,
}

impl Kind {
    fn from_name(name: &str) -> Kind {
        match name {
            "math" => Kind::Math,
            "mrow" => Kind::Mrow,
            "mi" => Kind::Mi,
            "mn" => Kind::Mn,
            "mo" => Kind::Mo,
            "mtext" => Kind::Mtext,
            "mspace" => Kind::Mspace,
            "mfrac" => Kind::Mfrac,
            "msqrt" => Kind::Msqrt,
            "mroot" => Kind::Mroot,
            "msub" => Kind::Msub,
            "msup" => Kind::Msup,
            "msubsup" => Kind::Msubsup,
            "munder" => Kind::Munder,
            "mover" => Kind::Mover,
            "munderover" => Kind::Munderover,
            "mtable" => Kind::Mtable,
            "mtr" => Kind::Mtr,
            "mtd" => Kind::Mtd,
            "mpadded" => Kind::Mpadded,
            "mphantom" => Kind::Mphantom,
            _ => Kind::Unknown,
        }
    }

    pub(crate) fn is_token(self) -> bool {
        matches!(self, Kind::Mi | Kind::Mn | Kind::Mo | Kind::Mtext)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub kind: Kind,
    pub attrs: Vec<(String, String)>,
    /// Text content of token elements, whitespace trimmed and collapsed.
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

struct Open {
    name: String,
    node: Node,
}

pub(crate) fn parse(input: &str) -> Result<Node, MathError> {
    let mut p = Parser { s: input, i: 0 };
    p.run()
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

impl Parser<'_> {
    fn err<T>(&self, message: &str) -> Result<T, MathError> {
        Err(MathError::Parse {
            message: message.to_string(),
            offset: u32::try_from(self.i).unwrap_or(u32::MAX),
        })
    }

    fn rest(&self) -> &str {
        &self.s[self.i..]
    }

    fn skip_ws(&mut self) {
        let r = self.rest();
        self.i += r.len() - r.trim_start_matches(is_xml_ws).len();
    }

    /// Skips text up to and including `end`.
    fn skip_past(&mut self, end: &str, what: &str) -> Result<(), MathError> {
        match self.rest().find(end) {
            Some(n) => {
                self.i += n + end.len();
                Ok(())
            }
            None => self.err(&format!("unterminated {what}")),
        }
    }

    fn run(&mut self) -> Result<Node, MathError> {
        if self.rest().starts_with('\u{feff}') {
            self.i += '\u{feff}'.len_utf8();
        }
        let mut stack: Vec<Open> = Vec::new();
        let mut root: Option<Node> = None;
        while self.i < self.s.len() {
            let r = self.rest();
            if r.starts_with("<!--") {
                self.skip_past("-->", "comment")?;
            } else if r.starts_with("<?") {
                self.skip_past("?>", "processing instruction")?;
            } else if r.starts_with("<![CDATA[") {
                self.i += 9;
                let start = self.i;
                self.skip_past("]]>", "CDATA section")?;
                let text = &self.s[start..self.i - 3];
                match stack.last_mut() {
                    Some(open) => open.node.text.push_str(text),
                    None => return self.err("text outside the root element"),
                }
            } else if r.starts_with("<!") {
                if !stack.is_empty() || root.is_some() {
                    return self.err("unexpected declaration");
                }
                self.skip_past(">", "declaration")?;
            } else if r.starts_with("</") {
                self.i += 2;
                let name = self.name()?;
                self.skip_ws();
                if !self.rest().starts_with('>') {
                    return self.err("expected '>'");
                }
                self.i += 1;
                let Some(open) = stack.pop() else {
                    return self.err("unexpected end tag");
                };
                if open.name != name {
                    return self.err(&format!("expected </{}>", open.name));
                }
                let node = finish(open.node);
                match stack.last_mut() {
                    Some(parent) => parent.node.children.push(node),
                    None => root = Some(node),
                }
            } else if r.starts_with('<') {
                if root.is_some() {
                    return self.err("content after the root element");
                }
                self.i += 1;
                let name = self.name()?;
                let mut attrs = Vec::new();
                let self_closing = loop {
                    let before = self.i;
                    self.skip_ws();
                    let r = self.rest();
                    if r.starts_with("/>") {
                        self.i += 2;
                        break true;
                    }
                    if r.starts_with('>') {
                        self.i += 1;
                        break false;
                    }
                    if self.i == before {
                        return self.err("expected whitespace before attribute");
                    }
                    attrs.push(self.attribute()?);
                };
                if stack.len() >= MAX_DEPTH {
                    return Err(MathError::TooDeep);
                }
                let node = Node {
                    kind: Kind::from_name(&name),
                    attrs,
                    text: String::new(),
                    children: Vec::new(),
                };
                if self_closing {
                    let node = finish(node);
                    match stack.last_mut() {
                        Some(parent) => parent.node.children.push(node),
                        None => root = Some(node),
                    }
                } else {
                    stack.push(Open { name, node });
                }
            } else {
                let end = r.find('<').unwrap_or(r.len());
                let raw = &r[..end];
                let text = self.unescape(raw)?;
                self.i += end;
                match stack.last_mut() {
                    Some(open) => open.node.text.push_str(&text),
                    None => {
                        if !text.chars().all(is_xml_ws) {
                            return self.err("text outside the root element");
                        }
                    }
                }
            }
        }
        if let Some(open) = stack.last() {
            return self.err(&format!("missing </{}>", open.name));
        }
        match root {
            Some(root) => Ok(root),
            None => self.err("no root element"),
        }
    }

    /// Reads an element or attribute name; drops a namespace prefix and
    /// lowercases it.
    fn name(&mut self) -> Result<String, MathError> {
        let r = self.rest();
        let len = r
            .find(|c: char| is_xml_ws(c) || matches!(c, '/' | '>' | '=' | '<' | '"' | '\''))
            .unwrap_or(r.len());
        if len == 0 {
            return self.err("expected a name");
        }
        let full = &r[..len];
        let local = full.rsplit(':').next().unwrap_or(full).to_ascii_lowercase();
        self.i += len;
        Ok(local)
    }

    fn attribute(&mut self) -> Result<(String, String), MathError> {
        let name = self.name()?;
        self.skip_ws();
        if !self.rest().starts_with('=') {
            return self.err("expected '=' after attribute name");
        }
        self.i += 1;
        self.skip_ws();
        let quote = match self.rest().chars().next() {
            Some(q @ ('"' | '\'')) => q,
            _ => return self.err("expected a quoted attribute value"),
        };
        self.i += 1;
        let r = self.rest();
        let Some(end) = r.find(quote) else {
            return self.err("unterminated attribute value");
        };
        let raw = &r[..end];
        if raw.contains('<') {
            return self.err("'<' in attribute value");
        }
        let value = self.unescape(raw)?;
        self.i += end + 1;
        Ok((name, value))
    }

    fn unescape(&self, raw: &str) -> Result<String, MathError> {
        if !raw.contains('&') {
            return Ok(raw.to_string());
        }
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        while let Some(amp) = rest.find('&') {
            out.push_str(&rest[..amp]);
            rest = &rest[amp + 1..];
            let Some(semi) = rest.find(';').filter(|&n| n <= 40) else {
                return self.err("'&' must start an entity; write &amp;");
            };
            let name = &rest[..semi];
            rest = &rest[semi + 1..];
            let ch = if let Some(num) = name.strip_prefix('#') {
                let value = match num.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => num.parse::<u32>().ok(),
                };
                match value.and_then(char::from_u32) {
                    Some(c) if c != '\0' => c,
                    _ => return self.err("invalid character reference"),
                }
            } else {
                match named_entity(name) {
                    Some(c) => c,
                    None => return self.err(&format!("unknown entity &{name};")),
                }
            };
            out.push(ch);
        }
        out.push_str(rest);
        Ok(out)
    }
}

fn is_xml_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// The XML entities plus a few MathML names that authors commonly type.
fn named_entity(name: &str) -> Option<char> {
    Some(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "minus" => '\u{2212}',
        "times" => '\u{d7}',
        "pm" | "PlusMinus" => '\u{b1}',
        "infin" => '\u{221e}',
        "it" | "InvisibleTimes" => '\u{2062}',
        "af" | "ApplyFunction" => '\u{2061}',
        "ic" | "InvisibleComma" => '\u{2063}',
        "le" | "leq" => '\u{2264}',
        "ge" | "geq" => '\u{2265}',
        "ne" => '\u{2260}',
        "rarr" | "rightarrow" => '\u{2192}',
        "larr" | "leftarrow" => '\u{2190}',
        "int" => '\u{222b}',
        "sum" => '\u{2211}',
        "prod" => '\u{220f}',
        "partial" | "PartialD" => '\u{2202}',
        _ => return None,
    })
}

/// Normalizes a finished element: token text is collected, trimmed, and its
/// whitespace collapsed; other elements drop their text.
fn finish(mut node: Node) -> Node {
    if node.kind.is_token() {
        let mut text = std::mem::take(&mut node.text);
        // Text of nested elements (not in the allowlist) still counts.
        for child in std::mem::take(&mut node.children) {
            collect_text(&child, &mut text);
        }
        node.text = collapse_ws(&text);
    } else {
        node.text.clear();
    }
    node
}

fn collect_text(node: &Node, out: &mut String) {
    out.push_str(&node.text);
    for c in &node.children {
        collect_text(c, out);
    }
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split(is_xml_ws).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tree_and_entities() {
        let n = parse(
            "<?xml version='1.0'?><!-- c --><math display=\"block\"><mi> x </mi><mo>&lt;&#x3D;&#61;</mo><mtext>a  \n b</mtext><mspace/></math>",
        )
        .unwrap();
        assert_eq!(n.kind, Kind::Math);
        assert_eq!(n.attr("display"), Some("block"));
        assert_eq!(n.children.len(), 4);
        assert_eq!(n.children[0].text, "x");
        assert_eq!(n.children[1].text, "<==");
        assert_eq!(n.children[2].text, "a b");
        assert_eq!(n.children[3].kind, Kind::Mspace);
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "",
            "<math>",
            "<math></mrow>",
            "<math><mi>x</math>",
            "<math a=b></math>",
            "<math>&bogus;</math>",
            "<math>&#0;</math>",
            "<math>a & b</math>",
            "<math></math><math></math>",
            "text",
            "<math><mi x=\"<\">x</mi></math>",
        ] {
            assert!(parse(bad).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn depth_is_limited() {
        let deep = "<mrow>".repeat(1000);
        let input = format!("<math>{deep}</math>");
        assert_eq!(parse(&input).unwrap_err(), MathError::TooDeep);
    }
}
