//! The terminal painter: draws the core's card tree (`inza_render::Card`)
//! as text, the way the native painters draw it with their text systems
//! (ABOUT.md, Card rendering). Styles become ANSI codes on a terminal and
//! disappear in plain text; media, which a terminal cannot show, become
//! bracketed placeholders.

use std::collections::BTreeMap;

use inza_core::render::{
    Block, Card, ColorName, DefinitionKind, DiffKind, Field, Inline, MediaKind, MediaSlot,
    PartNode, Section, Side, Style, TableRow, TypedComparison,
};
use unicode_width::UnicodeWidthStr;

use crate::output::Ansi;

/// How to draw a card.
#[derive(Default)]
pub struct Paint<'a> {
    pub ansi: Ansi,
    /// Show a collapsed hint. Without it, the hint is a placeholder that the
    /// interactive study opens on request.
    pub open_hint: bool,
    /// Typed answers by slot, for the comparison on the back.
    pub typed: Option<&'a BTreeMap<u32, TypedComparison>>,
}

impl Paint<'_> {
    /// With the hint open.
    pub fn open(ansi: Ansi) -> Self {
        Paint {
            ansi,
            open_hint: true,
            typed: None,
        }
    }

    /// The card as lines of text: the front area, note media, then (on the
    /// back) a rule, the answer area, and `personal` (DECK_DESIGN §8).
    pub fn card(&self, card: &Card) -> String {
        let mut p = Painter {
            opts: self,
            card,
            out: Vec::new(),
        };
        p.sections(&card.front);
        if !card.note_media.is_empty() {
            p.gap();
            p.media(&card.note_media, "");
        }
        if card.side == Side::Back && !(card.answer.is_empty() && card.personal.is_empty()) {
            p.gap();
            p.out.push(self.ansi.dim("────────"));
            p.sections(&card.answer);
            if !card.personal.is_empty() {
                p.gap();
                p.out.push(self.ansi.dim("Personal"));
                for part in &card.personal {
                    p.part(part, "");
                }
            }
        }
        while p.out.first().is_some_and(String::is_empty) {
            p.out.remove(0);
        }
        p.out.join("\n").trim_end().to_string()
    }
}

struct Painter<'a> {
    opts: &'a Paint<'a>,
    card: &'a Card,
    out: Vec<String>,
}

impl Painter<'_> {
    fn ansi(&self) -> Ansi {
        self.opts.ansi
    }

    /// One empty line between areas, never two.
    fn gap(&mut self) {
        if self.out.last().is_some_and(|l| !l.is_empty()) {
            self.out.push(String::new());
        }
    }

    fn push_text(&mut self, text: &str, indent: &str) {
        for line in text.split('\n') {
            self.out
                .push(format!("{indent}{line}").trim_end().to_string());
        }
    }

    fn sections(&mut self, sections: &[Section]) {
        for s in sections {
            self.gap();
            match s {
                Section::Content {
                    field,
                    collapsed,
                    parts,
                } => {
                    if *field == Field::Hint {
                        if *collapsed && !self.opts.open_hint {
                            self.out.push(self.ansi().dim("Hint: hidden"));
                            continue;
                        }
                        self.out.push(self.ansi().dim("Hint:"));
                    }
                    for (i, part) in parts.iter().enumerate() {
                        if i > 0 {
                            self.gap();
                        }
                        self.part(part, "");
                    }
                }
                Section::Occlusion { occlusion } => {
                    let n = occlusion.masks.len();
                    self.out.push(format!(
                        "[image: {}; {n} mask{}]",
                        clean(&occlusion.alt),
                        if n == 1 { "" } else { "s" }
                    ));
                }
                Section::TypedInput { slot } => {
                    let label = self.slot_label(*slot);
                    self.out
                        .push(self.ansi().dim(&format!("[type the answer{label}]")));
                }
                Section::TypedResults { slots } => {
                    for slot in slots {
                        self.typed_result(*slot);
                    }
                }
            }
        }
    }

    /// ` 2` when the card has several typed slots, so they can be told
    /// apart.
    fn slot_label(&self, slot: u32) -> String {
        if self.card.typed.len() > 1 {
            format!(" {}", slot + 1)
        } else {
            String::new()
        }
    }

    fn typed_result(&mut self, slot: u32) {
        let a = self.ansi();
        let label = self.slot_label(slot);
        match self.opts.typed.and_then(|t| t.get(&slot)) {
            Some(c) => {
                let verdict = if c.correct {
                    a.green("correct")
                } else {
                    a.red("wrong")
                };
                if a.on {
                    let diff: String = c
                        .segments
                        .iter()
                        .map(|s| match s.kind {
                            DiffKind::Same => clean(&s.text),
                            DiffKind::Extra => a.sgr("31;9", &clean(&s.text)),
                            DiffKind::Missing => a.sgr("32;4", &clean(&s.text)),
                        })
                        .collect();
                    self.out.push(format!("Typed{label}: {diff}  {verdict}"));
                } else {
                    self.out
                        .push(format!("Typed{label}: {}  ({verdict})", c.typed));
                }
                if !c.correct {
                    self.out
                        .push(format!("Expected{label}: {}", clean(&c.expected)));
                }
            }
            None => {
                let expected = self
                    .card
                    .typed
                    .iter()
                    .find(|t| t.slot == slot)
                    .and_then(|t| t.expected.as_deref())
                    .unwrap_or("");
                self.out
                    .push(format!("Expected{label}: {}", clean(expected)));
            }
        }
    }

    fn part(&mut self, part: &PartNode, indent: &str) {
        if let Some(l) = &part.label {
            self.out
                .push(format!("{indent}{}", self.ansi().dim(&clean(l))));
        }
        self.blocks(&part.blocks, indent);
        self.media(&part.media, indent);
    }

    fn media(&mut self, media: &[MediaSlot], indent: &str) {
        if media.is_empty() {
            return;
        }
        let items: Vec<String> = media.iter().map(media_placeholder).collect();
        let line = format!("{indent}{}", items.join(" "));
        self.out.push(self.ansi().dim(&line));
    }

    fn blocks(&mut self, blocks: &[Block], indent: &str) {
        for b in blocks {
            self.block(b, indent);
        }
    }

    fn block(&mut self, b: &Block, indent: &str) {
        let a = self.ansi();
        match b {
            Block::Paragraph { inlines, .. } => {
                let t = self.inlines(inlines);
                self.push_text(&t, indent);
            }
            Block::Heading { inlines, .. } => {
                let t = self.inlines(inlines);
                self.push_text(&a.bold(&t), indent);
            }
            Block::Blockquote { blocks, .. } => {
                self.blocks(blocks, &format!("{indent}{} ", a.dim("│")));
            }
            Block::Div { blocks, .. } => self.blocks(blocks, indent),
            Block::CodeBlock { inlines, .. } => {
                let t = self.inlines(inlines);
                self.push_text(t.trim_end_matches('\n'), &format!("{indent}    "));
            }
            Block::List { items, .. } => {
                for item in items {
                    let marker = if item.marker.is_empty() {
                        "•"
                    } else {
                        &item.marker
                    };
                    // The item's lines are indented past the marker; the
                    // marker then replaces the indent of the first line.
                    let start = self.out.len();
                    let inner = format!("{indent}{}", " ".repeat(marker.width() + 1));
                    self.blocks(&item.blocks, &inner);
                    let first = format!("{indent}{marker} ");
                    match self.out.get_mut(start) {
                        Some(line) => {
                            let text = line
                                .strip_prefix(inner.as_str())
                                .unwrap_or(line.trim_start());
                            *line = format!("{first}{text}").trim_end().to_string();
                        }
                        None => self.out.push(first.trim_end().to_string()),
                    }
                }
            }
            Block::DefinitionList { entries, .. } => {
                for e in entries {
                    match e.kind {
                        DefinitionKind::Term => {
                            let start = self.out.len();
                            self.blocks(&e.blocks, indent);
                            for l in &mut self.out[start..] {
                                *l = a.bold(l);
                            }
                        }
                        DefinitionKind::Description => {
                            self.blocks(&e.blocks, &format!("{indent}    "))
                        }
                    }
                }
            }
            Block::Table {
                caption,
                head,
                body,
                foot,
                columns,
                ..
            } => {
                if !caption.is_empty() {
                    self.blocks(caption, indent);
                }
                let rows: Vec<(bool, Vec<(u32, String)>)> = [head, body, foot]
                    .iter()
                    .enumerate()
                    .flat_map(|(group, rows)| rows.iter().map(move |r| (group, r)))
                    // `thead` rows, and leading rows of only `th` cells.
                    .scan(true, |leading, (group, r)| {
                        let all_th = !r.cells.is_empty() && r.cells.iter().all(|c| c.header);
                        *leading &= group == 0 || all_th;
                        Some((*leading, r))
                    })
                    .map(|(is_head, r)| (is_head, self.table_row(r)))
                    .collect();
                // Only the grid columns where a cell starts: a cell spans
                // its columns, and up to 1000 each, so the grid of a short
                // note can have millions of columns.
                let starts: std::collections::BTreeSet<u32> = rows
                    .iter()
                    .flat_map(|(_, cells)| cells.iter().map(|(c, _)| *c))
                    .filter(|c| c < columns)
                    .collect();
                let index: BTreeMap<u32, usize> = starts
                    .into_iter()
                    .enumerate()
                    .map(|(i, c)| (c, i))
                    .collect();
                let rows: Vec<(bool, Vec<Option<String>>)> = rows
                    .into_iter()
                    .map(|(is_head, cells)| {
                        let mut row = vec![None; index.len()];
                        for (c, text) in cells {
                            if let Some(&i) = index.get(&c) {
                                row[i] = Some(text);
                            }
                        }
                        (is_head, row)
                    })
                    .collect();
                for line in table(&rows, index.len(), a) {
                    self.out.push(format!("{indent}{line}"));
                }
            }
            Block::Math { mathml, .. } => {
                self.push_text(&math_text(mathml), &format!("{indent}  "))
            }
            Block::Rule => self.out.push(format!("{indent}{}", a.dim("────"))),
        }
    }

    /// The cells of a row with their first grid column; a cell spans
    /// `colspan` columns and its text sits in the first.
    fn table_row(&self, row: &TableRow) -> Vec<(u32, String)> {
        let mut cells = Vec::new();
        for c in &row.cells {
            let mut sub = Painter {
                opts: self.opts,
                card: self.card,
                out: Vec::new(),
            };
            sub.blocks(&c.blocks, "");
            let mut text = sub.out.join(" ").trim().to_string();
            if c.header {
                text = self.ansi().bold(&text);
            }
            cells.push((c.column, text));
        }
        cells
    }

    fn inlines(&self, inlines: &[Inline]) -> String {
        let a = self.ansi();
        let mut s = String::new();
        for i in inlines {
            match i {
                Inline::Text { text, style } => s.push_str(&styled(a, &clean(text), style)),
                Inline::LineBreak => s.push('\n'),
                Inline::Ruby { base, annotation } => {
                    s.push_str(&self.inlines(base));
                    s.push_str(&a.dim(&format!("({})", self.inlines(annotation))));
                }
                Inline::Math { mathml, style } => s.push_str(&styled(a, &math_text(mathml), style)),
                Inline::ClozeHole { text, .. } => s.push_str(&a.sgr("1;36", &clean(text))),
                Inline::Input {
                    slot, placeholder, ..
                } => {
                    let n = self.slot_label(*slot);
                    let inner = clean(placeholder.as_deref().unwrap_or("…"));
                    let t = if n.is_empty() {
                        format!("[{inner}]")
                    } else {
                        format!("[{}: {inner}]", n.trim_start())
                    };
                    s.push_str(&a.sgr("1;36", &t));
                }
            }
        }
        s
    }
}

/// Deck content without control characters (except newline and tab), so a
/// deck cannot send escape sequences to the terminal (colors, the title,
/// the clipboard).
pub fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect()
}

fn media_placeholder(m: &MediaSlot) -> String {
    let kind = match m.kind {
        MediaKind::Image => "image",
        MediaKind::Audio => "audio",
        MediaKind::Video => "video",
    };
    match m.alt.as_deref().or(m.label.as_deref()) {
        Some(name) => format!("[{kind}: {}]", clean(name)),
        None => format!("[{kind}]"),
    }
}

/// SGR codes for a run of text.
fn styled(a: Ansi, text: &str, st: &Style) -> String {
    let link = st.link.as_deref().map(clean);
    if !a.on {
        return match &link {
            Some(href) if href != text => format!("{text} <{href}>"),
            _ => text.to_string(),
        };
    }
    let mut codes: Vec<String> = Vec::new();
    let mut add = |c: &str| codes.push(c.to_string());
    if st.bold || st.cloze.as_ref().is_some_and(|c| c.active) {
        add("1");
    }
    if st.italic || st.var {
        add("3");
    }
    if st.underline
        || st.inserted
        || st.link.is_some()
        || st.cloze.as_ref().is_some_and(|c| c.active)
    {
        add("4");
    }
    if st.strike || st.deleted {
        add("9");
    }
    let fg = st
        .color
        .or_else(|| st.highlight.and_then(|h| h.color_name()));
    if let Some(c) = fg {
        add(&color_code(c, false));
    } else if st.code || st.kbd || st.samp {
        add("36");
    }
    match (st.background, st.mark) {
        (Some(c), _) => add(&color_code(c, true)),
        (None, true) => add("30;43"),
        _ => {}
    }
    let mut out = a.sgr(&codes.join(";"), text);
    if let Some(href) = &link
        && href != text
    {
        out.push_str(&a.dim(&format!(" <{href}>")));
    }
    out
}

/// The SGR code of a deck color (DECK_DESIGN §6, Color): the 8 basic
/// colors, and the 256-color palette for orange.
fn color_code(c: ColorName, background: bool) -> String {
    let base = if background { 40 } else { 30 };
    match c {
        ColorName::Red => (base + 1).to_string(),
        ColorName::Orange => format!("{};5;208", base + 8),
        ColorName::Yellow => (base + 3).to_string(),
        ColorName::Green => (base + 2).to_string(),
        ColorName::Blue => (base + 4).to_string(),
        ColorName::Purple => (base + 5).to_string(),
        ColorName::Gray => {
            if background {
                "100".into()
            } else {
                "90".into()
            }
        }
    }
}

/// A grid with `│` between columns and a rule under the header rows.
fn table(rows: &[(bool, Vec<Option<String>>)], columns: usize, a: Ansi) -> Vec<String> {
    let width = |s: &str| strip_ansi(s).width();
    let mut widths = vec![0; columns];
    for (_, cells) in rows {
        for (i, c) in cells.iter().enumerate() {
            widths[i] = widths[i].max(c.as_deref().map_or(0, width));
        }
    }
    let mut out = Vec::new();
    let mut after_head = false;
    for (is_head, cells) in rows {
        if after_head && !is_head {
            let rule: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
            out.push(a.dim(&rule.join("─┼─")));
        }
        after_head = *is_head;
        let line: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| {
                let t = c.as_deref().unwrap_or("");
                format!("{t}{}", " ".repeat(w - width(t)))
            })
            .collect();
        out.push(
            line.join(&format!(" {} ", a.dim("│")))
                .trim_end()
                .to_string(),
        );
    }
    out
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

// ---- MathML as linear text ----

enum MathNode {
    Element(String, Vec<MathNode>),
    Text(String),
}

/// MathML (already sanitized by the core) as one line of text:
/// `x^2`, `(a+b)/(c)`, `√(x)`. A terminal has no math layout.
pub fn math_text(mathml: &str) -> String {
    let mut pos = 0;
    let nodes = parse_math(mathml, &mut pos);
    clean(linear(&nodes).trim())
}

fn parse_math(s: &str, pos: &mut usize) -> Vec<MathNode> {
    let mut nodes = Vec::new();
    while *pos < s.len() {
        let rest = &s[*pos..];
        if rest.starts_with("</") {
            *pos += rest.find('>').map_or(rest.len(), |i| i + 1);
            return nodes;
        }
        if rest.starts_with('<') {
            let end = tag_end(rest);
            let inner = &rest[1..end.saturating_sub(1)];
            let self_closing = inner.ends_with('/');
            let name: String = inner
                .trim_end_matches('/')
                .chars()
                .take_while(|c| !c.is_whitespace())
                .collect();
            *pos += end;
            let children = if self_closing {
                Vec::new()
            } else {
                parse_math(s, pos)
            };
            nodes.push(MathNode::Element(name, children));
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            nodes.push(MathNode::Text(unescape(&rest[..end])));
            *pos += end;
        }
    }
    nodes
}

/// The length of the tag at the start of `s`, quotes respected.
fn tag_end(s: &str) -> usize {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return i + 1,
            _ => {}
        }
    }
    s.len()
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

fn linear(nodes: &[MathNode]) -> String {
    nodes.iter().map(linear_node).collect()
}

fn linear_node(n: &MathNode) -> String {
    let (name, kids) = match n {
        MathNode::Text(t) => return t.split_whitespace().collect::<Vec<_>>().join(" "),
        MathNode::Element(name, kids) => (name, kids),
    };
    let arg = |i: usize| kids.get(i).map(linear_node).unwrap_or_default();
    let group = |i: usize| {
        let t = arg(i);
        if t.chars().count() <= 1 {
            t
        } else {
            format!("({t})")
        }
    };
    match name.as_str() {
        "mfrac" => format!("{}/{}", group(0), group(1)),
        "msqrt" => format!("√{}", {
            let t = linear(kids);
            if t.chars().count() <= 1 {
                t
            } else {
                format!("({t})")
            }
        }),
        "mroot" => format!("{}√{}", group(1), group(0)),
        "msup" | "mover" => format!("{}^{}", arg(0), group(1)),
        "msub" | "munder" => format!("{}_{}", arg(0), group(1)),
        "msubsup" | "munderover" => format!("{}_{}^{}", arg(0), group(1), group(2)),
        "mo" => {
            let t = linear(kids);
            match t.as_str() {
                "=" | "+" | "−" | "-" | "×" | "÷" | "<" | ">" | "≤" | "≥" | "≠" | "→" | "±" =>
                {
                    format!(" {t} ")
                }
                "," => ", ".into(),
                _ => t,
            }
        }
        "mtable" => format!(
            "[{}]",
            kids.iter().map(linear_node).collect::<Vec<_>>().join("; ")
        ),
        "mtr" => kids.iter().map(linear_node).collect::<Vec<_>>().join(", "),
        "mspace" => " ".into(),
        "mphantom" => String::new(),
        _ => linear(kids),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn math_reads_as_linear_text() {
        assert_eq!(
            math_text("<math><msup><mi>x</mi><mn>2</mn></msup></math>"),
            "x^2"
        );
        assert_eq!(
            math_text(
                "<math><mfrac><mrow><mi>a</mi><mo>+</mo><mi>b</mi></mrow><mi>c</mi></mfrac></math>"
            ),
            "(a + b)/c"
        );
        assert_eq!(
            math_text(
                "<math display=\"block\"><msqrt><mn>2</mn></msqrt><mo>&lt;</mo><mn>1.5</mn></math>"
            ),
            "√2 < 1.5"
        );
        assert_eq!(
            math_text("<math><msubsup><mo>∫</mo><mn>0</mn><mn>1</mn></msubsup><mi>x</mi></math>"),
            "∫_0^1x"
        );
    }

    #[test]
    fn content_cannot_send_escape_sequences() {
        assert_eq!(
            clean("a\x1b]0;title\x07b\x1b[31mc\u{9b}d\ne\tf"),
            "a]0;titleb[31mcd\ne\tf"
        );
    }

    #[test]
    fn tables_align_by_display_width() {
        let rows = vec![
            (
                true,
                vec![Some("かな".to_string()), Some("romaji".to_string())],
            ),
            (false, vec![Some("あ".to_string()), Some("a".to_string())]),
        ];
        let lines = table(&rows, 2, Ansi::default());
        assert_eq!(lines, vec!["かな │ romaji", "─────┼───────", "あ   │ a"]);
    }
}
