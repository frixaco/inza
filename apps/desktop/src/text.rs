//! A paragraph element that lays out inline content itself.
//!
//! GPUI's text element wraps styled runs, but it cannot place ruby above its
//! base, inline math, sub- and superscript baselines, or inline answer fields.
//! [`RichText`] breaks the paragraph at Unicode line break opportunities
//! (UAX #14), shapes each fragment with GPUI's text system, wraps greedily,
//! and paints fragments, ruby, math glyphs, and fields on shared baselines.
//!
//! Views draw again on every hover and caret blink, so a paragraph keeps
//! its shaped fragments between frames: they are cached by the hash of its
//! content ([`PIECES`]), and a frame that draws the same card again skips
//! breaking and shaping.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gpui_kit::*;
use inza_math::{MathItem, MathLayout};
use unicode_linebreak::{BreakOpportunity, linebreaks};
use unicode_segmentation::UnicodeSegmentation as _;

/// The style of a run of text.
#[derive(Clone)]
pub struct Run {
    pub font: Font,
    pub size: f32,
    pub color: Hsla,
    /// A fill behind the text (`mark`, `background-color`, inline code).
    pub background: Option<Hsla>,
    pub background_radius: f32,
    pub underline: bool,
    pub strike: bool,
    /// Baseline shift upwards, in pixels (superscript is positive).
    pub shift: f32,
    pub link: Option<SharedString>,
}

/// Inline content of a paragraph.
#[derive(Clone)]
pub enum Item {
    Text(String, Run),
    /// `br`.
    Break,
    /// A base with its annotation above it.
    Ruby {
        base: Vec<(String, Run)>,
        annotation: Vec<(String, Run)>,
    },
    /// Laid-out math, drawn from the bundled math font by glyph ID.
    Math {
        /// Identifies the layout: the hash of its source and size.
        key: u64,
        layout: Rc<MathLayout>,
        color: Hsla,
        /// For the layout's fallback text runs.
        fallback: Font,
    },
    /// A field: an inline typed-answer input.
    Field {
        text: Option<String>,
        placeholder: String,
        run: Run,
        placeholder_color: Hsla,
        fill: Hsla,
        border: Hsla,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Start,
    Center,
    End,
}

/// Paragraph settings.
#[derive(Clone)]
pub struct Para {
    pub align: Align,
    /// Right-to-left paragraph: lines start at the right.
    pub rtl: bool,
    /// Wrap at break opportunities (off for code blocks).
    pub wrap: bool,
    /// The base font size, for empty lines.
    pub size: f32,
    /// CSS `line-height` as a multiple of the font size.
    pub line_height: f32,
}

impl Hash for Run {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.font.hash(h);
        self.size.to_bits().hash(h);
        self.color.hash(h);
        self.background.hash(h);
        self.background_radius.to_bits().hash(h);
        self.underline.hash(h);
        self.strike.hash(h);
        self.shift.to_bits().hash(h);
        self.link.hash(h);
    }
}

impl Hash for Item {
    fn hash<H: Hasher>(&self, h: &mut H) {
        std::mem::discriminant(self).hash(h);
        match self {
            Item::Text(text, run) => (text, run).hash(h),
            Item::Break => {}
            Item::Ruby { base, annotation } => (base, annotation).hash(h),
            Item::Math {
                key,
                color,
                fallback,
                ..
            } => (key, color, fallback).hash(h),
            Item::Field {
                text,
                placeholder,
                run,
                placeholder_color,
                fill,
                border,
            } => (text, placeholder, run, placeholder_color, fill, border).hash(h),
        }
    }
}

impl Hash for Para {
    fn hash<H: Hasher>(&self, h: &mut H) {
        (self.align, self.rtl, self.wrap).hash(h);
        self.size.to_bits().hash(h);
        self.line_height.to_bits().hash(h);
    }
}

/// A cache that drops its least recently used half when it is full.
pub struct Lru<K, V> {
    map: HashMap<K, (V, u64)>,
    clock: u64,
    capacity: usize,
}

impl<K: Hash + Eq, V: Clone> Lru<K, V> {
    pub fn new(capacity: usize) -> Self {
        Lru {
            map: HashMap::new(),
            clock: 0,
            capacity,
        }
    }

    pub fn get_or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> V {
        self.clock += 1;
        if let Some((v, used)) = self.map.get_mut(&key) {
            *used = self.clock;
            return v.clone();
        }
        if self.map.len() >= self.capacity {
            let mut ages: Vec<u64> = self.map.values().map(|(_, used)| *used).collect();
            let half = ages.len() / 2;
            let cut = *ages.select_nth_unstable(half).1;
            self.map.retain(|_, (_, used)| *used > cut);
        }
        let v = make();
        self.map.insert(key, (v.clone(), self.clock));
        v
    }
}

thread_local! {
    /// Paragraphs of recent frames, by the hash of their items and settings.
    static PIECES: RefCell<Lru<u64, Rc<Vec<Piece>>>> = RefCell::new(Lru::new(4096));
}

/// The hash of anything hashable, for cache keys.
pub fn key(value: &impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

pub struct RichText {
    items: Vec<Item>,
    para: Para,
}

impl RichText {
    pub fn new(items: Vec<Item>, para: Para) -> Self {
        RichText { items, para }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Brk {
    No,
    /// Between the graphemes of a long word: used only when the word does
    /// not fit on a line of its own (CSS `overflow-wrap: anywhere`).
    Anywhere,
    Allowed,
    Forced,
}

/// A segment wider than this many em may break between its graphemes.
/// Shorter words keep their shaping (joining, kerning) in one piece.
const LONG_WORD_EM: f32 = 16.0;

struct Shaped {
    line: ShapedLine,
    run: Run,
    /// Raw font ascent and descent of the shaped line.
    ascent: f32,
    descent: f32,
    width: f32,
}

enum Kind {
    Text(Shaped),
    Empty,
    Ruby {
        base: Vec<Shaped>,
        base_width: f32,
        base_ascent: f32,
        annotation: Vec<Shaped>,
        annotation_width: f32,
        annotation_descent: f32,
    },
    Math {
        layout: Rc<MathLayout>,
        color: Hsla,
        fallback: Font,
    },
    Field {
        label: Shaped,
        fill: Hsla,
        border: Hsla,
        pad: f32,
    },
}

pub struct Piece {
    kind: Kind,
    width: f32,
    /// Width of trailing whitespace, which hangs at the end of a line.
    trail: f32,
    ascent: f32,
    descent: f32,
    brk: Brk,
}

#[derive(Clone, Copy)]
pub struct LineBox {
    start: usize,
    end: usize,
    /// Width without the last piece's trailing whitespace.
    width: f32,
    ascent: f32,
    descent: f32,
}

fn shape(window: &Window, text: &str, run: &Run) -> Shaped {
    let thickness = px((run.size / 16.0).max(1.0));
    let text_run = TextRun {
        len: text.len(),
        font: run.font.clone(),
        color: run.color,
        background_color: None,
        underline: run.underline.then_some(UnderlineStyle {
            thickness,
            color: Some(run.color),
            wavy: false,
        }),
        strikethrough: run.strike.then_some(StrikethroughStyle {
            thickness,
            color: Some(run.color),
        }),
    };
    let line = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(run.size),
        &[text_run],
        None,
    );
    Shaped {
        ascent: f32::from(line.ascent),
        descent: f32::from(line.descent),
        width: f32::from(line.width()),
        line,
        run: run.clone(),
    }
}

fn shape_all(window: &Window, runs: &[(String, Run)]) -> (Vec<Shaped>, f32) {
    let shaped: Vec<Shaped> = runs
        .iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, run)| shape(window, text, run))
        .collect();
    let width = shaped.iter().map(|s| s.width).sum();
    (shaped, width)
}

/// Ascent and descent of a run's line box: CSS half-leading around the font.
fn leading(para: &Para, size: f32, ascent: f32, descent: f32) -> (f32, f32) {
    let half = (size * para.line_height - (ascent + descent)) / 2.0;
    (ascent + half.max(0.0), descent + half.max(0.0))
}

fn prepare(items: &[Item], para: &Para, window: &Window) -> Vec<Piece> {
    // The paragraph as one string, so break opportunities see the context
    // across style changes. Atomic items stand in as U+FFFC.
    let mut full = String::new();
    let mut spans = Vec::with_capacity(items.len());
    for item in items {
        let start = full.len();
        match item {
            Item::Text(text, _) => full.push_str(text),
            Item::Break => full.push('\n'),
            _ => full.push('\u{FFFC}'),
        }
        spans.push(start..full.len());
    }
    let opportunities: Vec<(usize, BreakOpportunity)> = linebreaks(&full).collect();
    let brk_at = |pos: usize| -> Brk {
        if pos == 0 {
            return Brk::No;
        }
        match opportunities.binary_search_by_key(&pos, |(p, _)| *p) {
            Ok(i) => match opportunities[i].1 {
                BreakOpportunity::Mandatory => Brk::Forced,
                BreakOpportunity::Allowed if para.wrap => Brk::Allowed,
                BreakOpportunity::Allowed => Brk::No,
            },
            Err(_) => Brk::No,
        }
    };
    let empty = |brk: Brk| {
        let (ascent, descent) = leading(para, para.size, para.size * 0.8, para.size * 0.2);
        Piece {
            kind: Kind::Empty,
            width: 0.0,
            trail: 0.0,
            ascent,
            descent,
            brk,
        }
    };

    let mut pieces = Vec::new();
    for (item, span) in items.iter().zip(spans) {
        match item {
            Item::Text(_, run) => {
                let mut cuts: Vec<usize> = vec![span.start];
                cuts.extend(
                    opportunities
                        .iter()
                        .map(|(p, _)| *p)
                        .filter(|p| *p > span.start && *p < span.end),
                );
                cuts.push(span.end);
                for pair in cuts.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    let brk = brk_at(a);
                    let text = full[a..b].trim_end_matches(['\n', '\r']);
                    if text.is_empty() {
                        pieces.push(empty(brk));
                        continue;
                    }
                    let shaped = shape(window, text, run);
                    if para.wrap && shaped.width > LONG_WORD_EM * run.size {
                        for (k, (_, g)) in text.grapheme_indices(true).enumerate() {
                            let shaped = shape(window, g, run);
                            let (ascent, descent) =
                                leading(para, run.size, shaped.ascent, shaped.descent);
                            let ws = g.trim().is_empty();
                            pieces.push(Piece {
                                width: shaped.width,
                                trail: if ws { shaped.width } else { 0.0 },
                                ascent: ascent + run.shift,
                                descent: (descent - run.shift).max(0.0),
                                brk: if k == 0 { brk } else { Brk::Anywhere },
                                kind: Kind::Text(shaped),
                            });
                        }
                        continue;
                    }
                    let trimmed = text.trim_end();
                    let trail = if trimmed.len() < text.len() {
                        // Measured, not looked up by index: right-to-left
                        // glyphs are not in text order.
                        (shaped.width - shape(window, trimmed, run).width).max(0.0)
                    } else {
                        0.0
                    };
                    let (ascent, descent) = leading(para, run.size, shaped.ascent, shaped.descent);
                    pieces.push(Piece {
                        width: shaped.width,
                        trail,
                        ascent: ascent + run.shift,
                        descent: (descent - run.shift).max(0.0),
                        brk,
                        kind: Kind::Text(shaped),
                    });
                }
            }
            Item::Break => pieces.push(empty(brk_at(span.start))),
            Item::Ruby { base, annotation } => {
                let (base, base_width) = shape_all(window, base);
                let (annotation, annotation_width) = shape_all(window, annotation);
                let base_ascent = base.iter().map(|s| s.ascent).fold(0.0, f32::max);
                let base_descent = base.iter().map(|s| s.descent).fold(0.0, f32::max);
                let size = base.iter().map(|s| s.run.size).fold(para.size, f32::max);
                let annotation_ascent = annotation.iter().map(|s| s.ascent).fold(0.0, f32::max);
                let annotation_descent = annotation.iter().map(|s| s.descent).fold(0.0, f32::max);
                let (ascent, descent) = leading(para, size, base_ascent, base_descent);
                pieces.push(Piece {
                    width: base_width.max(annotation_width),
                    trail: 0.0,
                    ascent: ascent.max(base_ascent + 1.0 + annotation_ascent + annotation_descent),
                    descent,
                    brk: brk_at(span.start),
                    kind: Kind::Ruby {
                        base,
                        base_width,
                        base_ascent,
                        annotation,
                        annotation_width,
                        annotation_descent,
                    },
                });
            }
            Item::Math {
                layout,
                color,
                fallback,
                ..
            } => pieces.push(Piece {
                width: layout.width,
                trail: 0.0,
                ascent: layout.ascent + 2.0,
                descent: layout.descent + 2.0,
                brk: brk_at(span.start),
                kind: Kind::Math {
                    layout: layout.clone(),
                    color: *color,
                    fallback: fallback.clone(),
                },
            }),
            Item::Field {
                text,
                placeholder,
                run,
                placeholder_color,
                fill,
                border,
            } => {
                let mut label_run = run.clone();
                let label = match text {
                    Some(text) if !text.is_empty() => text.clone(),
                    _ => {
                        label_run.color = *placeholder_color;
                        placeholder.clone()
                    }
                };
                let label = shape(window, &label, &label_run);
                let pad = 5.0;
                let width = (run.size * 4.0).max(label.width + 24.0);
                pieces.push(Piece {
                    width: width + 4.0,
                    trail: 0.0,
                    ascent: label.ascent + pad + 2.0,
                    descent: label.descent + pad + 2.0,
                    brk: brk_at(span.start),
                    kind: Kind::Field {
                        label,
                        fill: *fill,
                        border: *border,
                        pad,
                    },
                });
            }
        }
    }
    pieces
}

fn break_lines(pieces: &[Piece], width: Option<f32>) -> Vec<LineBox> {
    let finish = |start: usize, end: usize| {
        let slice = &pieces[start..end];
        let full: f32 = slice.iter().map(|p| p.width).sum();
        LineBox {
            start,
            end,
            width: full - slice.last().map_or(0.0, |p| p.trail),
            ascent: slice.iter().map(|p| p.ascent).fold(0.0, f32::max),
            descent: slice.iter().map(|p| p.descent).fold(0.0, f32::max),
        }
    };
    let mut lines = Vec::new();
    let mut start = 0;
    let mut used = 0.0;
    let mut i = 0;
    let joined = |b: Brk| matches!(b, Brk::No | Brk::Anywhere);
    while i < pieces.len() {
        // A word: pieces up to the next break opportunity.
        let mut j = i + 1;
        while j < pieces.len() && joined(pieces[j].brk) {
            j += 1;
        }
        let word: f32 = pieces[i..j].iter().map(|p| p.width).sum();
        let fit = word - pieces[j - 1].trail;
        let forced = pieces[i].brk == Brk::Forced;
        if i > start && (forced || width.is_some_and(|w| used + fit > w + 0.5)) {
            lines.push(finish(start, i));
            start = i;
            used = 0.0;
        }
        match width {
            // Too long for a line of its own: break between graphemes.
            Some(w)
                if used + fit > w + 0.5
                    && pieces[i + 1..j].iter().any(|p| p.brk == Brk::Anywhere) =>
            {
                let mut k = i;
                while k < j {
                    let mut m = k + 1;
                    while m < j && pieces[m].brk == Brk::No {
                        m += 1;
                    }
                    let part: f32 = pieces[k..m].iter().map(|p| p.width).sum();
                    if k > start && used + part - pieces[m - 1].trail > w + 0.5 {
                        lines.push(finish(start, k));
                        start = k;
                        used = 0.0;
                    }
                    used += part;
                    k = m;
                }
            }
            _ => used += word,
        }
        i = j;
    }
    if start < pieces.len() {
        lines.push(finish(start, pieces.len()));
    }
    lines
}

impl IntoElement for RichText {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for RichText {
    type RequestLayoutState = Rc<Vec<Piece>>;
    type PrepaintState = Vec<LineBox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let pieces = PIECES.with_borrow_mut(|cache| {
            cache.get_or_insert_with(key(&(&self.items, &self.para)), || {
                Rc::new(prepare(&self.items, &self.para, window))
            })
        });
        let measured = pieces.clone();
        let wrap = self.para.wrap;
        let layout_id = window.request_measured_layout(
            Style::default(),
            move |known, available, _window, _cx| {
                let width = known.width.map(f32::from).or(match available.width {
                    AvailableSpace::Definite(w) => Some(f32::from(w)),
                    AvailableSpace::MinContent => Some(0.0),
                    AvailableSpace::MaxContent => None,
                });
                let lines = break_lines(&measured, if wrap { width } else { None });
                let w = lines.iter().map(|l| l.width).fold(0.0, f32::max);
                let h: f32 = lines.iter().map(|l| l.ascent + l.descent).sum();
                size(
                    known.width.unwrap_or(px(w.ceil())),
                    known.height.unwrap_or(px(h.ceil())),
                )
            },
        );
        (layout_id, pieces)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        pieces: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let width = f32::from(bounds.size.width);
        break_lines(pieces, if self.para.wrap { Some(width) } else { None })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        pieces: &mut Self::RequestLayoutState,
        lines: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let left = f32::from(bounds.origin.x);
        let box_width = f32::from(bounds.size.width);
        let mut y = f32::from(bounds.origin.y);
        let mut links: Vec<(Bounds<Pixels>, SharedString)> = Vec::new();
        for line in lines.iter() {
            let baseline = y + line.ascent;
            let free = (box_width - line.width).max(0.0);
            let offset = match (self.para.align, self.para.rtl) {
                (Align::Center, _) => free / 2.0,
                (Align::Start, false) | (Align::End, true) => 0.0,
                (Align::Start, true) | (Align::End, false) => free,
            };
            let slice = &pieces[line.start..line.end];
            // The x of each piece: right to left lines run backwards.
            let mut xs = vec![0.0; slice.len()];
            if self.para.rtl {
                let mut x = left + offset - slice.last().map_or(0.0, |p| p.trail);
                for k in (0..slice.len()).rev() {
                    // The shaper puts a piece's trailing space on its right;
                    // in a right-to-left line the gap belongs on its left.
                    xs[k] = x + slice[k].trail;
                    x += slice[k].width;
                }
            } else {
                let mut x = left + offset;
                for (k, piece) in slice.iter().enumerate() {
                    xs[k] = x;
                    x += piece.width;
                }
            }
            paint_backgrounds(slice, &xs, baseline, window);
            for (k, piece) in slice.iter().enumerate() {
                paint_piece(
                    piece,
                    xs[k],
                    baseline,
                    k + 1 == slice.len(),
                    &mut links,
                    window,
                    cx,
                );
            }
            y += line.ascent + line.descent;
        }
        if !links.is_empty() {
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                if let Some((_, url)) = links.iter().find(|(b, _)| b.contains(&event.position)) {
                    cx.open_url(url);
                }
            });
        }
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
}

fn paint_shaped(shaped: &Shaped, x: f32, baseline: f32, window: &mut Window, cx: &mut App) {
    let top = baseline - shaped.run.shift - shaped.ascent;
    let _ = shaped.line.paint(
        point(px(x), px(top)),
        px(shaped.ascent + shaped.descent),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn paint_piece(
    piece: &Piece,
    x: f32,
    baseline: f32,
    last_in_line: bool,
    links: &mut Vec<(Bounds<Pixels>, SharedString)>,
    window: &mut Window,
    cx: &mut App,
) {
    match &piece.kind {
        Kind::Empty => {}
        Kind::Text(shaped) => {
            let run = &shaped.run;
            let top = baseline - run.shift - shaped.ascent;
            let width = piece.width - if last_in_line { piece.trail } else { 0.0 };
            paint_shaped(shaped, x, baseline, window, cx);
            if let Some(url) = &run.link {
                links.push((
                    rect(x, top, width, shaped.ascent + shaped.descent),
                    url.clone(),
                ));
            }
        }
        Kind::Ruby {
            base,
            base_width,
            base_ascent,
            annotation,
            annotation_width,
            annotation_descent,
        } => {
            let mut bx = x + (piece.width - base_width) / 2.0;
            for shaped in base {
                if let Some(fill) = shaped.run.background {
                    let top = baseline - shaped.ascent;
                    window.paint_quad(fill_quad(
                        rect(
                            bx,
                            top - 1.0,
                            shaped.width,
                            shaped.ascent + shaped.descent + 2.0,
                        ),
                        fill,
                    ));
                }
                paint_shaped(shaped, bx, baseline, window, cx);
                bx += shaped.width;
            }
            let annotation_baseline = baseline - base_ascent - 1.0 - annotation_descent;
            let mut ax = x + (piece.width - annotation_width) / 2.0;
            for shaped in annotation {
                paint_shaped(shaped, ax, annotation_baseline, window, cx);
                ax += shaped.width;
            }
        }
        Kind::Math {
            layout,
            color,
            fallback,
        } => paint_math(
            layout,
            *color,
            fallback,
            x,
            baseline - layout.ascent,
            window,
            cx,
        ),
        Kind::Field {
            label,
            fill,
            border,
            pad,
        } => {
            let top = baseline - label.ascent - pad;
            window.paint_quad(quad(
                rect(
                    x + 2.0,
                    top,
                    piece.width - 4.0,
                    label.ascent + label.descent + pad * 2.0,
                ),
                px(6.0),
                *fill,
                px(1.0),
                *border,
                BorderStyle::Solid,
            ));
            paint_shaped(label, x + 12.0, baseline, window, cx);
        }
    }
}

/// Fills behind text, one box per run of adjacent pieces with the same fill,
/// so a highlighted phrase is one box, not one per word.
fn paint_backgrounds(slice: &[Piece], xs: &[f32], baseline: f32, window: &mut Window) {
    fn fill_of(piece: &Piece) -> Option<(Hsla, &Shaped)> {
        match &piece.kind {
            Kind::Text(shaped) => shaped.run.background.map(|c| (c, shaped)),
            _ => None,
        }
    }
    let mut k = 0;
    while k < slice.len() {
        let Some((color, first)) = fill_of(&slice[k]) else {
            k += 1;
            continue;
        };
        let mut end = k + 1;
        while end < slice.len() && fill_of(&slice[end]).is_some_and(|(c, _)| c == color) {
            end += 1;
        }
        let mut x0 = f32::MAX;
        let mut x1 = f32::MIN;
        for i in k..end {
            // Trailing space of the group's last piece stays unfilled.
            let w = slice[i].width - if i + 1 == end { slice[i].trail } else { 0.0 };
            x0 = x0.min(xs[i]);
            x1 = x1.max(xs[i] + w);
        }
        let top = baseline - first.run.shift - first.ascent;
        window.paint_quad(quad(
            rect(x0, top - 1.0, x1 - x0, first.ascent + first.descent + 2.0),
            px(first.run.background_radius),
            color,
            px(0.0),
            transparent_black(),
            BorderStyle::Solid,
        ));
        k = end;
    }
}

fn fill_quad(bounds: Bounds<Pixels>, color: Hsla) -> PaintQuad {
    fill(bounds, color)
}

/// Draws an inza-math layout with its top-left corner at `(x, top)`.
pub fn paint_math(
    layout: &MathLayout,
    color: Hsla,
    fallback: &Font,
    x: f32,
    top: f32,
    window: &mut Window,
    cx: &mut App,
) {
    let font_id = window
        .text_system()
        .resolve_font(&font(inza_math::FONT_FAMILY));
    for item in &layout.items {
        match item {
            MathItem::Glyph(g) => {
                let _ = window.paint_glyph(
                    point(px(x + g.x), px(top + g.y)),
                    font_id,
                    GlyphId(g.glyph_id as u32),
                    px(g.font_size),
                    color,
                );
            }
            MathItem::Rule(r) => {
                window.paint_quad(fill(rect(x + r.x, top + r.y, r.width, r.height), color));
            }
            MathItem::Text(t) => {
                let mut f = fallback.clone();
                if t.bold {
                    f.weight = FontWeight::BOLD;
                }
                if t.italic {
                    f.style = FontStyle::Italic;
                }
                let run = Run {
                    font: f,
                    size: t.font_size,
                    color,
                    background: None,
                    background_radius: 0.0,
                    underline: false,
                    strike: false,
                    shift: 0.0,
                    link: None,
                };
                let shaped = shape(window, &t.text, &run);
                paint_shaped(&shaped, x + t.x, top + t.y, window, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Brk, Kind, Lru, Piece, break_lines};

    /// A hit keeps the value; a full cache drops the entries used least
    /// recently, not the one just used.
    #[test]
    fn the_cache_drops_what_was_used_least_recently() {
        let mut c = Lru::new(4);
        for k in ["a", "b", "c", "d"] {
            c.get_or_insert_with(k, || k.to_uppercase());
        }
        assert_eq!(c.get_or_insert_with("a", || unreachable!()), "A");
        c.get_or_insert_with("e", || "E".into());
        assert_eq!(c.get_or_insert_with("a", || unreachable!()), "A");
        assert_eq!(c.get_or_insert_with("b", || "new".into()), "new");
    }

    fn piece(width: f32, trail: f32, brk: Brk) -> Piece {
        Piece {
            kind: Kind::Empty,
            width,
            trail,
            ascent: 1.0,
            descent: 0.0,
            brk,
        }
    }

    fn lines(pieces: &[Piece], width: f32) -> Vec<(usize, usize)> {
        break_lines(pieces, Some(width))
            .iter()
            .map(|l| (l.start, l.end))
            .collect()
    }

    /// A word too long for a line of its own starts a line and breaks
    /// between its graphemes, filling each line; one that fits on a line of
    /// its own moves down whole.
    #[test]
    fn a_long_word_breaks_anywhere_only_when_it_does_not_fit() {
        // "ab " then a 10-grapheme word of width 10 each.
        let mut p = vec![piece(30.0, 10.0, Brk::No)];
        p.push(piece(10.0, 0.0, Brk::Allowed));
        p.extend((1..10).map(|_| piece(10.0, 0.0, Brk::Anywhere)));
        assert_eq!(lines(&p, 45.0), [(0, 1), (1, 5), (5, 9), (9, 11)]);
        // Wide enough for the word alone: no break inside it.
        assert_eq!(lines(&p, 100.0), [(0, 1), (1, 11)]);
        assert_eq!(lines(&p, 200.0), [(0, 11)]);
    }
}
