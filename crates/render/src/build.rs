//! Builds card tree blocks from sanitized HTML.

use std::mem;

use crate::highlight::highlight;
use crate::sanitize::{SafeElement, SafeNode, serialize_element, style_colors};
use crate::tree::{
    Baseline, Block, BlockAttrs, CellScope, ClozeMark, DefinitionEntry, DefinitionKind, Dir,
    Inline, ListItem, NumberType, Style, TableCell, TableRow, TypedSlot,
};

/// How cloze spans render.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ClozeMode<'a> {
    /// Not a cloze card: cloze spans render as plain spans.
    Off,
    /// The front of the card for cloze `active`: its answers are absent.
    Front { active: &'a str, typed: bool },
    /// The back: every answer is shown; `active` is marked.
    Back { active: &'a str, typed: bool },
}

pub(crate) struct Builder<'a> {
    mode: ClozeMode<'a>,
    /// Typed-answer slots found so far on the card.
    pub typed: &'a mut Vec<TypedSlot>,
    list_depth: u32,
    /// Inside ruby or `pre`: block elements render as inline content.
    inline_only: u32,
    /// Inside `pre`: whitespace is kept.
    pre: u32,
}

/// What anonymous paragraphs of a flow become.
#[derive(Default)]
struct Para {
    heading: Option<u8>,
    attrs: BlockAttrs,
}

const HOLE: &str = "…";

impl<'a> Builder<'a> {
    pub fn new(mode: ClozeMode<'a>, typed: &'a mut Vec<TypedSlot>) -> Self {
        Builder {
            mode,
            typed,
            list_depth: 0,
            inline_only: 0,
            pre: 0,
        }
    }

    pub fn blocks(&mut self, nodes: &[SafeNode]) -> Vec<Block> {
        self.flow_into(nodes, &Style::default(), Para::default())
    }

    fn flow_into(&mut self, nodes: &[SafeNode], style: &Style, para: Para) -> Vec<Block> {
        let mut out = Vec::new();
        let mut pending = Vec::new();
        self.flow(nodes, style, &para, &mut out, &mut pending);
        flush(&para, &mut out, &mut pending);
        out
    }

    fn flow(
        &mut self,
        nodes: &[SafeNode],
        style: &Style,
        para: &Para,
        out: &mut Vec<Block>,
        pending: &mut Vec<Inline>,
    ) {
        for node in nodes {
            match node {
                SafeNode::Text(text) => pending.push(Inline::Text {
                    text: text.clone(),
                    style: style.clone(),
                }),
                SafeNode::Element(element) => self.element(element, style, para, out, pending),
            }
        }
    }

    fn element(
        &mut self,
        el: &SafeElement,
        style: &Style,
        para: &Para,
        out: &mut Vec<Block>,
        pending: &mut Vec<Inline>,
    ) {
        if el.math {
            if el.name == "math" {
                let mut mathml = String::new();
                serialize_element(el, &mut mathml);
                if el.attr("display") == Some("block") && self.inline_only == 0 {
                    flush(para, out, pending);
                    out.push(Block::Math {
                        mathml,
                        style: style.clone(),
                        attrs: block_attrs(el),
                    });
                } else {
                    pending.push(Inline::Math {
                        mathml,
                        style: style.clone(),
                    });
                }
            } else {
                self.flow(&el.children, style, para, out, pending);
            }
            return;
        }
        let name = el.name;
        if self.inline_only > 0 && is_block(name) {
            if name == "br" && self.pre > 0 {
                push_text(pending, "\n", style);
            } else if name == "br" {
                pending.push(Inline::LineBreak);
            } else {
                let style = inline_style(style, el, self.pre > 0);
                self.flow(&el.children, &style, para, out, pending);
            }
            return;
        }
        match name {
            "br" => pending.push(Inline::LineBreak),
            "rp" => {}
            "ruby" => self.ruby(el, style, para, out, pending),
            "span" if el.attr("data-cloze").is_some() => self.cloze(el, style, para, out, pending),
            "p" => {
                flush(para, out, pending);
                let para = Para {
                    heading: None,
                    attrs: block_attrs(el),
                };
                out.extend(self.flow_into(&el.children, style, para));
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                flush(para, out, pending);
                let para = Para {
                    heading: Some(name.as_bytes()[1] - b'0'),
                    attrs: block_attrs(el),
                };
                out.extend(self.flow_into(&el.children, style, para));
            }
            "blockquote" => {
                flush(para, out, pending);
                out.push(Block::Blockquote {
                    blocks: self.flow_into(&el.children, style, Para::default()),
                    attrs: block_attrs(el),
                });
            }
            "hr" => {
                flush(para, out, pending);
                out.push(Block::Rule);
            }
            "pre" => {
                flush(para, out, pending);
                out.push(self.code_block(el, style));
            }
            "ul" | "ol" => {
                flush(para, out, pending);
                out.push(self.list(el, style));
            }
            "dl" => {
                flush(para, out, pending);
                out.push(self.definition_list(el, style));
            }
            "table" => {
                flush(para, out, pending);
                out.push(self.table(el, style));
            }
            // `div`, and table or list parts outside their container.
            _ if is_block(name) => {
                flush(para, out, pending);
                out.push(Block::Div {
                    blocks: self.flow_into(&el.children, style, Para::default()),
                    attrs: block_attrs(el),
                });
            }
            _ => {
                let style = inline_style(style, el, self.pre > 0);
                self.flow(&el.children, &style, para, out, pending);
            }
        }
    }

    fn ruby(
        &mut self,
        el: &SafeElement,
        style: &Style,
        para: &Para,
        out: &mut Vec<Block>,
        pending: &mut Vec<Inline>,
    ) {
        let style = inline_style(style, el, self.pre > 0);
        self.inline_only += 1;
        let mut base = Vec::new();
        for child in &el.children {
            match child {
                SafeNode::Element(rt) if rt.is("rt") => {
                    let mut annotation = Vec::new();
                    let rt_style = inline_style(&style, rt, self.pre > 0);
                    self.flow(&rt.children, &rt_style, para, out, &mut annotation);
                    pending.push(Inline::Ruby {
                        base: mem::take(&mut base),
                        annotation,
                    });
                }
                SafeNode::Element(rp) if rp.is("rp") => {}
                other => self.flow(std::slice::from_ref(other), &style, para, out, &mut base),
            }
        }
        // A base without an annotation is ordinary text.
        pending.extend(base);
        self.inline_only -= 1;
    }

    fn cloze(
        &mut self,
        el: &SafeElement,
        style: &Style,
        para: &Para,
        out: &mut Vec<Block>,
        pending: &mut Vec<Inline>,
    ) {
        let id = el.attr("data-cloze").unwrap_or_default();
        let hint = el
            .attr("title")
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(str::to_string);
        // On a cloze span, `title` is only the hint, never a tooltip.
        let mut style = inline_style(style, el, self.pre > 0);
        style.title = None;
        let (active, typed, front) = match self.mode {
            ClozeMode::Off => {
                self.flow(&el.children, &style, para, out, pending);
                return;
            }
            ClozeMode::Front { active, typed } => (active, typed, true),
            ClozeMode::Back { active, typed } => (active, typed, false),
        };
        let is_active = id == active;
        let slot = (is_active && typed).then(|| {
            let slot = self.typed.len() as u32;
            self.typed.push(TypedSlot {
                slot,
                expected: (!front).then(|| expected_answer(&el.children)),
                cloze: Some(id.to_string()),
            });
            slot
        });
        if is_active && front {
            pending.push(match slot {
                Some(slot) => Inline::Input {
                    slot,
                    cloze: Some(id.to_string()),
                    placeholder: hint,
                },
                None => Inline::ClozeHole {
                    cloze: id.to_string(),
                    text: format!("[{}]", hint.as_deref().unwrap_or(HOLE)),
                    hint,
                },
            });
            return;
        }
        style.cloze = Some(ClozeMark {
            cloze: id.to_string(),
            active: is_active,
        });
        self.flow(&el.children, &style, para, out, pending);
    }

    fn code_block(&mut self, el: &SafeElement, style: &Style) -> Block {
        let mut significant = el.children.iter().filter(|node| match node {
            SafeNode::Text(text) => !text.trim().is_empty(),
            SafeNode::Element(_) => true,
        });
        let language = match (significant.next(), significant.next()) {
            (Some(SafeNode::Element(code)), None) if code.is("code") => {
                code.attr("data-language").map(str::to_string)
            }
            _ => None,
        };
        let mut style = style.clone();
        style.code = false;
        self.pre += 1;
        self.inline_only += 1;
        let mut inlines = Vec::new();
        let mut ignored = Vec::new();
        self.flow(
            &el.children,
            &style,
            &Para::default(),
            &mut ignored,
            &mut inlines,
        );
        self.inline_only -= 1;
        self.pre -= 1;
        let mut inlines = merge_runs(inlines);
        // A browser does not show one final newline in `pre`.
        if let Some(Inline::Text { text, .. }) = inlines.last_mut()
            && text.ends_with('\n')
        {
            text.pop();
            if text.is_empty() {
                inlines.pop();
            }
        }
        if let Some(language) = &language {
            inlines = apply_highlight(inlines, language);
        }
        Block::CodeBlock {
            language,
            inlines,
            attrs: block_attrs(el),
        }
    }

    fn list(&mut self, el: &SafeElement, style: &Style) -> Block {
        let ordered = el.name == "ol";
        let start = el.attr("start").and_then(|v| v.parse::<i64>().ok());
        let reversed = ordered && el.attr("reversed").is_some();
        let number_type = el.attr("type").map(|t| match t {
            "a" => NumberType::LowerAlpha,
            "A" => NumberType::UpperAlpha,
            "i" => NumberType::LowerRoman,
            "I" => NumberType::UpperRoman,
            _ => NumberType::Decimal,
        });
        let count = el
            .children
            .iter()
            .filter(|n| matches!(n, SafeNode::Element(li) if li.is("li")))
            .count() as i64;
        let step = if reversed { -1 } else { 1 };
        let mut number = start.unwrap_or(if reversed { count } else { 1 });
        self.list_depth += 1;
        let depth = self.list_depth;
        let mut items: Vec<ListItem> = Vec::new();
        for child in &el.children {
            match child {
                SafeNode::Element(li) if li.is("li") => {
                    let value = li.attr("value").and_then(|v| v.parse::<i64>().ok());
                    if let Some(value) = value {
                        number = value;
                    }
                    let marker = if ordered {
                        format_number(number, number_type.unwrap_or(NumberType::Decimal))
                    } else {
                        bullet(depth).to_string()
                    };
                    items.push(ListItem {
                        marker,
                        value,
                        blocks: self.flow_into(&li.children, style, Para::default()),
                        attrs: block_attrs(li),
                    });
                    number = number.saturating_add(step);
                }
                SafeNode::Text(text) if text.trim().is_empty() => {}
                other => {
                    let blocks =
                        self.flow_into(std::slice::from_ref(other), style, Para::default());
                    match items.last_mut() {
                        Some(item) => item.blocks.extend(blocks),
                        None if !blocks.is_empty() => items.push(ListItem {
                            marker: String::new(),
                            value: None,
                            blocks,
                            attrs: BlockAttrs::default(),
                        }),
                        None => {}
                    }
                }
            }
        }
        self.list_depth -= 1;
        Block::List {
            ordered,
            start: start.filter(|_| ordered),
            reversed,
            number_type: number_type.filter(|_| ordered),
            items,
            attrs: block_attrs(el),
        }
    }

    fn definition_list(&mut self, el: &SafeElement, style: &Style) -> Block {
        let mut entries: Vec<DefinitionEntry> = Vec::new();
        // `div` may group `dt` and `dd` inside `dl`.
        let mut nodes: Vec<&SafeNode> = Vec::new();
        for child in &el.children {
            match child {
                SafeNode::Element(div) if div.is("div") => nodes.extend(div.children.iter()),
                other => nodes.push(other),
            }
        }
        for node in nodes {
            match node {
                SafeNode::Element(item) if item.is("dt") || item.is("dd") => {
                    entries.push(DefinitionEntry {
                        kind: if item.is("dt") {
                            DefinitionKind::Term
                        } else {
                            DefinitionKind::Description
                        },
                        blocks: self.flow_into(&item.children, style, Para::default()),
                        attrs: block_attrs(item),
                    });
                }
                SafeNode::Text(text) if text.trim().is_empty() => {}
                other => {
                    let blocks =
                        self.flow_into(std::slice::from_ref(other), style, Para::default());
                    match entries.last_mut() {
                        Some(entry) => entry.blocks.extend(blocks),
                        None if !blocks.is_empty() => entries.push(DefinitionEntry {
                            kind: DefinitionKind::Description,
                            blocks,
                            attrs: BlockAttrs::default(),
                        }),
                        None => {}
                    }
                }
            }
        }
        Block::DefinitionList {
            entries,
            attrs: block_attrs(el),
        }
    }

    fn table(&mut self, el: &SafeElement, style: &Style) -> Block {
        let mut caption = Vec::new();
        let mut head = Vec::new();
        let mut body = Vec::new();
        let mut foot = Vec::new();
        let mut columns = 0;
        let mut loose_rows: Vec<&SafeElement> = Vec::new();
        let elements = el.children.iter().filter_map(|n| match n {
            SafeNode::Element(e) => Some(e),
            SafeNode::Text(_) => None,
        });
        for child in elements {
            match child.name {
                "caption" => {
                    caption = self.flow_into(&child.children, style, Para::default());
                }
                "thead" | "tbody" | "tfoot" => {
                    let rows: Vec<&SafeElement> = child_elements(child, "tr").collect();
                    let (rows, width) = self.rows(&rows, style);
                    columns = columns.max(width);
                    match child.name {
                        "thead" => head.extend(rows),
                        "tbody" => body.extend(rows),
                        _ => foot.extend(rows),
                    }
                }
                "tr" => loose_rows.push(child),
                _ => {}
            }
        }
        if !loose_rows.is_empty() {
            let (rows, width) = self.rows(&loose_rows, style);
            columns = columns.max(width);
            body.extend(rows);
        }
        Block::Table {
            caption,
            head,
            body,
            foot,
            columns,
            attrs: block_attrs(el),
        }
    }

    /// The rows of one row group, with grid columns resolved.
    fn rows(&mut self, rows: &[&SafeElement], style: &Style) -> (Vec<TableRow>, u32) {
        let count = rows.len() as u32;
        // Rows still covered by a cell above, per column.
        let mut covered: Vec<u32> = Vec::new();
        let mut width = 0;
        let mut out = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let remaining = count - index as u32;
            let mut column = 0usize;
            let mut cells = Vec::new();
            for cell in row.children.iter().filter_map(|n| match n {
                SafeNode::Element(e) if e.is("th") || e.is("td") => Some(e),
                _ => None,
            }) {
                while covered.get(column).is_some_and(|&rows| rows > 0) {
                    column += 1;
                }
                let colspan: u32 = cell
                    .attr("colspan")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1);
                let rowspan: u32 = match cell.attr("rowspan").and_then(|v| v.parse().ok()) {
                    Some(0) => remaining,
                    Some(n) => n.min(remaining),
                    None => 1,
                };
                let end = column + colspan as usize;
                if covered.len() < end {
                    covered.resize(end, 0);
                }
                for slot in &mut covered[column..end] {
                    *slot = rowspan;
                }
                cells.push(TableCell {
                    header: cell.is("th"),
                    column: column as u32,
                    colspan,
                    rowspan,
                    scope: cell.attr("scope").map(|s| match s {
                        "row" => CellScope::Row,
                        "col" => CellScope::Col,
                        "rowgroup" => CellScope::Rowgroup,
                        _ => CellScope::Colgroup,
                    }),
                    blocks: self.flow_into(&cell.children, style, Para::default()),
                    attrs: block_attrs(cell),
                });
                column = end;
            }
            width = width.max(covered.len() as u32);
            for rows in &mut covered {
                *rows = rows.saturating_sub(1);
            }
            out.push(TableRow {
                cells,
                attrs: block_attrs(row),
            });
        }
        (out, width)
    }
}

fn child_elements<'e>(el: &'e SafeElement, name: &'e str) -> impl Iterator<Item = &'e SafeElement> {
    el.children.iter().filter_map(move |n| match n {
        SafeNode::Element(e) if e.is(name) => Some(e),
        _ => None,
    })
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "hr"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "div"
            | "blockquote"
            | "pre"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "table"
            | "caption"
            | "thead"
            | "tbody"
            | "tfoot"
            | "tr"
            | "th"
            | "td"
            | "br"
    )
}

fn block_attrs(el: &SafeElement) -> BlockAttrs {
    BlockAttrs {
        lang: el.attr("lang").map(str::to_string),
        dir: el.attr("dir").map(parse_dir),
        title: el.attr("title").map(str::to_string),
    }
}

fn parse_dir(dir: &str) -> Dir {
    match dir {
        "rtl" => Dir::Rtl,
        "ltr" => Dir::Ltr,
        _ => Dir::Auto,
    }
}

fn inline_style(parent: &Style, el: &SafeElement, in_pre: bool) -> Style {
    let mut style = parent.clone();
    match el.name {
        "strong" | "b" => style.bold = true,
        "em" | "i" => style.italic = true,
        "u" => style.underline = true,
        "s" => style.strike = true,
        "ins" => style.inserted = true,
        "del" => style.deleted = true,
        "mark" => style.mark = true,
        "small" => style.small = true,
        "sub" => style.baseline = Baseline::Sub,
        "sup" => style.baseline = Baseline::Super,
        "kbd" => style.kbd = true,
        "samp" => style.samp = true,
        "var" => style.var = true,
        "code" if !in_pre => style.code = true,
        "a" => {
            if let Some(href) = el.attr("href") {
                style.link = Some(href.to_string());
            }
        }
        _ => {}
    }
    if let Some(css) = el.attr("style") {
        let (color, background) = style_colors(css);
        if color.is_some() {
            style.color = color;
        }
        if background.is_some() {
            style.background = background;
        }
    }
    if let Some(lang) = el.attr("lang") {
        style.lang = Some(lang.to_string());
    }
    if let Some(dir) = el.attr("dir") {
        style.dir = Some(parse_dir(dir));
    }
    if let Some(title) = el.attr("title") {
        style.title = Some(title.to_string());
    }
    style
}

/// Ends the current anonymous paragraph.
fn flush(para: &Para, out: &mut Vec<Block>, pending: &mut Vec<Inline>) {
    if pending.is_empty() {
        return;
    }
    let inlines = normalize(mem::take(pending));
    if inlines.is_empty() {
        return;
    }
    out.push(match para.heading {
        Some(level) => Block::Heading {
            level,
            inlines,
            attrs: para.attrs.clone(),
        },
        None => Block::Paragraph {
            inlines,
            attrs: para.attrs.clone(),
        },
    });
}

fn push_text(out: &mut Vec<Inline>, text: &str, style: &Style) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text {
        text: last,
        style: last_style,
    }) = out.last_mut()
        && last_style == style
    {
        last.push_str(text);
        return;
    }
    out.push(Inline::Text {
        text: text.to_string(),
        style: style.clone(),
    });
}

fn merge_runs(inlines: Vec<Inline>) -> Vec<Inline> {
    let mut out = Vec::with_capacity(inlines.len());
    for inline in inlines {
        match inline {
            Inline::Text { text, style } => push_text(&mut out, &text, &style),
            Inline::Ruby { base, annotation } => out.push(Inline::Ruby {
                base: merge_runs(base),
                annotation: merge_runs(annotation),
            }),
            other => out.push(other),
        }
    }
    out
}

fn is_collapsible(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

/// Collapses whitespace as a browser does in normal flow: each run becomes
/// one space; spaces at the start, the end, and around line breaks go.
fn normalize(inlines: Vec<Inline>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::with_capacity(inlines.len());
    let mut after_space = true;
    for inline in inlines {
        match inline {
            Inline::Text { text, style } => {
                let mut collapsed = String::with_capacity(text.len());
                for c in text.chars() {
                    if is_collapsible(c) {
                        if !after_space {
                            collapsed.push(' ');
                            after_space = true;
                        }
                    } else {
                        collapsed.push(c);
                        after_space = false;
                    }
                }
                push_text(&mut out, &collapsed, &style);
            }
            Inline::LineBreak => {
                trim_end(&mut out);
                out.push(Inline::LineBreak);
                after_space = true;
            }
            Inline::Ruby { base, annotation } => {
                let base = normalize(base);
                let annotation = normalize(annotation);
                if base.is_empty() && annotation.is_empty() {
                    continue;
                }
                out.push(Inline::Ruby { base, annotation });
                after_space = false;
            }
            other => {
                out.push(other);
                after_space = false;
            }
        }
    }
    trim_end(&mut out);
    // One final line break shows nothing.
    if out.len() > 1 && matches!(out.last(), Some(Inline::LineBreak)) {
        out.pop();
    }
    out
}

fn trim_end(out: &mut Vec<Inline>) {
    if let Some(Inline::Text { text, .. }) = out.last_mut()
        && text.ends_with(' ')
    {
        text.pop();
        if text.is_empty() {
            out.pop();
        }
    }
}

fn apply_highlight(inlines: Vec<Inline>, language: &str) -> Vec<Inline> {
    let code: String = inlines
        .iter()
        .filter_map(|i| match i {
            Inline::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let ranges = highlight(&code, language);
    if ranges.is_empty() {
        return inlines;
    }
    let mut out = Vec::new();
    let mut offset = 0;
    let mut next = 0;
    for inline in inlines {
        let Inline::Text { text, style } = inline else {
            out.push(inline);
            continue;
        };
        let end = offset + text.len();
        let mut pos = offset;
        while pos < end {
            while next < ranges.len() && ranges[next].end <= pos {
                next += 1;
            }
            let (until, kind) = match ranges.get(next) {
                Some(range) if range.start <= pos => (range.end.min(end), Some(range.kind)),
                Some(range) => (range.start.min(end), None),
                None => (end, None),
            };
            let mut style = style.clone();
            style.highlight = kind;
            push_text(&mut out, &text[pos - offset..until - offset], &style);
            pos = until;
        }
        offset = end;
    }
    out
}

/// The text of a cloze answer without tags; `rt` and `rp` are left out.
pub(crate) fn expected_answer(nodes: &[SafeNode]) -> String {
    fn walk(nodes: &[SafeNode], out: &mut String) {
        for node in nodes {
            match node {
                SafeNode::Text(text) => out.push_str(text),
                SafeNode::Element(el) if el.is("rt") || el.is("rp") => {}
                SafeNode::Element(el) if el.is("br") => out.push(' '),
                SafeNode::Element(el) => walk(&el.children, out),
            }
        }
    }
    let mut text = String::new();
    walk(nodes, &mut text);
    text.split(is_collapsible)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn format_number(n: i64, kind: NumberType) -> String {
    let body = match kind {
        NumberType::Decimal => n.to_string(),
        NumberType::LowerAlpha => alpha(n).unwrap_or_else(|| n.to_string()),
        NumberType::UpperAlpha => alpha(n)
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| n.to_string()),
        NumberType::LowerRoman => roman(n).unwrap_or_else(|| n.to_string()),
        NumberType::UpperRoman => roman(n)
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| n.to_string()),
    };
    format!("{body}.")
}

/// `a`…`z`, `aa`…, as CSS `lower-alpha`.
fn alpha(mut n: i64) -> Option<String> {
    if n < 1 {
        return None;
    }
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push(b'a' + (n % 26) as u8);
        n /= 26;
    }
    out.reverse();
    String::from_utf8(out).ok()
}

/// As CSS `lower-roman`, for 1 to 3999.
fn roman(mut n: i64) -> Option<String> {
    if !(1..=3999).contains(&n) {
        return None;
    }
    const TABLE: [(i64, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for (value, digits) in TABLE {
        while n >= value {
            out.push_str(digits);
            n -= value;
        }
    }
    Some(out)
}

fn bullet(depth: u32) -> &'static str {
    match depth {
        0 | 1 => "•",
        2 => "◦",
        _ => "▪",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sanitize::sanitize;

    fn blocks(html: &str) -> Vec<Block> {
        let mut typed = Vec::new();
        Builder::new(ClozeMode::Off, &mut typed).blocks(&sanitize(html, false))
    }

    fn text(t: &str) -> Inline {
        Inline::Text {
            text: t.to_string(),
            style: Style::default(),
        }
    }

    fn para(inlines: Vec<Inline>) -> Block {
        Block::Paragraph {
            inlines,
            attrs: BlockAttrs::default(),
        }
    }

    #[test]
    fn whitespace_collapses() {
        assert_eq!(blocks("  a \n\t b  "), vec![para(vec![text("a b")])]);
        assert_eq!(
            blocks("a <br> b<br>"),
            vec![para(vec![text("a"), Inline::LineBreak, text("b")])]
        );
        assert_eq!(
            blocks("a\u{a0}\u{a0}b"),
            vec![para(vec![text("a\u{a0}\u{a0}b")])]
        );
        assert_eq!(
            blocks(" <p> x </p> \n <p>y</p> "),
            vec![para(vec![text("x")]), para(vec![text("y")])]
        );
    }

    #[test]
    fn numbering() {
        assert_eq!(format_number(4, NumberType::LowerRoman), "iv.");
        assert_eq!(format_number(28, NumberType::LowerAlpha), "ab.");
        assert_eq!(format_number(0, NumberType::UpperAlpha), "0.");
        assert_eq!(format_number(1994, NumberType::UpperRoman), "MCMXCIV.");
    }

    #[test]
    fn expected_answer_skips_ruby_text() {
        let nodes = sanitize(
            "<ruby>私<rp>(</rp><rt>わたし</rt><rp>)</rp></ruby> <b>は</b>\n x",
            false,
        );
        assert_eq!(expected_answer(&nodes), "私 は x");
    }

    #[test]
    fn code_keeps_whitespace() {
        let b = blocks("<pre>  a\n    b\n</pre>");
        assert_eq!(
            b,
            vec![Block::CodeBlock {
                language: None,
                inlines: vec![text("  a\n    b")],
                attrs: BlockAttrs::default()
            }]
        );
    }
}
