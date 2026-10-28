//! Layout of the MathML tree into boxes, following the MathML Core layout
//! algorithms and the OpenType MATH parameters.
//!
//! Internally every box has its origin on the baseline at its left edge and
//! y grows upwards. [`layout_root`] converts to the public y-down display
//! list.

use crate::font::{Font, Stretched, font};
use crate::opdict::{self, Form, LARGEOP, MOVABLELIMITS, STRETCHY, SYMMETRIC};
use crate::parse::{Kind, Node};
use crate::variant::Variant;
use crate::{GlyphItem, MathDisplay, MathItem, MathLayout, RuleItem, TextItem};

/// Largest length an attribute may ask for, in em.
const MAX_EM: f32 = 1000.0;

#[derive(Clone, Debug)]
enum Item {
    Glyph {
        gid: u16,
        x: f32,
        y: f32,
        size: f32,
    },
    /// `y` is the bottom edge.
    Rule {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Text {
        text: String,
        x: f32,
        y: f32,
        w: f32,
        size: f32,
        bold: bool,
        italic: bool,
    },
}

/// Properties of an embellished operator, carried up to the element that
/// applies its spacing.
#[derive(Clone, Copy, Debug, Default)]
struct OpInfo {
    lspace: f32,
    rspace: f32,
    largeop: bool,
}

#[derive(Clone, Debug, Default)]
struct MBox {
    width: f32,
    ascent: f32,
    descent: f32,
    italic: f32,
    /// Horizontal position of the top accent attachment, if the box has one.
    top_accent: Option<f32>,
    items: Vec<Item>,
    op: Option<OpInfo>,
    /// A token drawn as one glyph; script shifts then ignore its box depth.
    char_like: bool,
}

impl MBox {
    /// Adds the items of `b` shifted by `(dx, dy)` and grows the vertical
    /// extent to include it. The caller sets the width.
    fn place(&mut self, b: MBox, dx: f32, dy: f32) {
        self.ascent = self.ascent.max(b.ascent + dy);
        self.descent = self.descent.max(b.descent - dy);
        for item in b.items {
            self.items.push(match item {
                Item::Glyph { gid, x, y, size } => Item::Glyph {
                    gid,
                    x: x + dx,
                    y: y + dy,
                    size,
                },
                Item::Rule { x, y, w, h } => Item::Rule {
                    x: x + dx,
                    y: y + dy,
                    w,
                    h,
                },
                Item::Text {
                    text,
                    x,
                    y,
                    w,
                    size,
                    bold,
                    italic,
                } => Item::Text {
                    text,
                    x: x + dx,
                    y: y + dy,
                    w,
                    size,
                    bold,
                    italic,
                },
            });
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Style {
    display: bool,
    level: u32,
    cramped: bool,
    variant: Option<Variant>,
}

impl Style {
    /// Style of scripts, limits, and inline fraction parts.
    fn script(self) -> Style {
        Style {
            display: false,
            level: self.level.saturating_add(1),
            ..self
        }
    }

    fn cramp(self) -> Style {
        Style {
            cramped: true,
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stretch {
    None,
    Vertical { ascent: f32, descent: f32 },
    Horizontal(f32),
}

/// What a parent tells an embellished operator.
#[derive(Clone, Copy, Debug)]
struct Emb {
    form: Form,
    stretch: Stretch,
    /// The operator is an accent over a base.
    accent: bool,
}

const NO_EMB: Emb = Emb {
    form: Form::Infix,
    stretch: Stretch::None,
    accent: false,
};

pub(crate) fn layout_root(root: &Node, font_size: f32) -> MathLayout {
    let display = root
        .attr("display")
        .is_some_and(|d| d.trim().eq_ignore_ascii_case("block"));
    let engine = Engine {
        f: font(),
        base: font_size,
    };
    let style = Style {
        display,
        level: 0,
        cramped: false,
        variant: None,
    };
    let b = engine.node(root, style, NO_EMB);
    let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
    let ascent = fin(b.ascent);
    let descent = fin(b.descent);
    let items = b
        .items
        .into_iter()
        .map(|item| match item {
            Item::Glyph { gid, x, y, size } => MathItem::Glyph(GlyphItem {
                glyph_id: gid,
                x: fin(x),
                y: fin(ascent - y),
                font_size: fin(size),
            }),
            Item::Rule { x, y, w, h } => MathItem::Rule(RuleItem {
                x: fin(x),
                y: fin(ascent - (y + h)),
                width: fin(w),
                height: fin(h),
            }),
            Item::Text {
                text,
                x,
                y,
                w,
                size,
                bold,
                italic,
            } => MathItem::Text(TextItem {
                text,
                x: fin(x),
                y: fin(ascent - y),
                width: fin(w),
                font_size: fin(size),
                bold,
                italic,
            }),
        })
        .collect();
    MathLayout {
        font_size,
        display: if display {
            MathDisplay::Block
        } else {
            MathDisplay::Inline
        },
        width: fin(b.width),
        ascent,
        descent,
        baseline: ascent,
        items,
    }
}

/// The `mo` at the core of an embellished operator (MathML Core §3.2.4).
fn core_mo(n: &Node) -> Option<&Node> {
    match n.kind {
        Kind::Mo => Some(n),
        Kind::Msub
        | Kind::Msup
        | Kind::Msubsup
        | Kind::Munder
        | Kind::Mover
        | Kind::Munderover
        | Kind::Mfrac => n.children.first().and_then(core_mo),
        Kind::Mrow | Kind::Mpadded | Kind::Mphantom => {
            let mut inflow = n.children.iter().filter(|c| !is_space_like(c));
            match (inflow.next(), inflow.next()) {
                (Some(only), None) => core_mo(only),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_space_like(n: &Node) -> bool {
    match n.kind {
        Kind::Mtext | Kind::Mspace => true,
        Kind::Mrow | Kind::Mpadded | Kind::Mphantom => n.children.iter().all(is_space_like),
        _ => false,
    }
}

/// `mo` text as drawn: ASCII hyphen is a minus sign, apostrophe a prime.
fn operator_text(text: &str) -> &str {
    match text {
        "-" => "\u{2212}",
        "'" => "\u{2032}",
        _ => text,
    }
}

fn single_char(text: &str) -> Option<char> {
    let mut it = text.chars();
    let c = it.next()?;
    it.next().is_none().then_some(c)
}

/// The combining form of an accent, which the font positions over x-height
/// letters and can widen.
fn accent_form(c: char) -> char {
    match c {
        '^' | '\u{2C6}' => '\u{302}',
        '~' | '\u{2DC}' => '\u{303}',
        '\u{AF}' => '\u{304}',
        '\u{203E}' => '\u{305}',
        '\u{2C7}' => '\u{30C}',
        '\u{2D8}' => '\u{306}',
        '\u{2D9}' => '\u{307}',
        '\u{A8}' => '\u{308}',
        '\u{B4}' => '\u{301}',
        '`' => '\u{300}',
        '\u{2DA}' => '\u{30A}',
        '\u{2DD}' => '\u{30B}',
        '\u{2192}' => '\u{20D7}',
        '\u{2190}' => '\u{20D6}',
        '\u{2194}' => '\u{20E1}',
        _ => c,
    }
}

/// Characters that take no space and draw nothing.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{2061}'..='\u{2064}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}')
}

/// Estimated advance, in em, of a character drawn with a system font.
fn fallback_advance(c: char) -> f32 {
    match c {
        '\u{300}'..='\u{36F}'
        | '\u{1AB0}'..='\u{1AFF}'
        | '\u{20D0}'..='\u{20FF}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FE20}'..='\u{FE2F}' => 0.0,
        '\u{1100}'..='\u{115F}'
        | '\u{2E80}'..='\u{A4CF}'
        | '\u{AC00}'..='\u{D7A3}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FE30}'..='\u{FE4F}'
        | '\u{FF00}'..='\u{FF60}'
        | '\u{FFE0}'..='\u{FFE6}'
        | '\u{1F300}'..='\u{1FAFF}'
        | '\u{20000}'..='\u{3FFFD}' => 1.0,
        _ => 0.6,
    }
}

struct Engine {
    f: &'static Font,
    base: f32,
}

impl Engine {
    fn size(&self, level: u32) -> f32 {
        let c = &self.f.c;
        let first = if c.script_percent_scale_down > 0.0 {
            c.script_percent_scale_down / 100.0
        } else {
            0.71
        };
        let second = if c.script_script_percent_scale_down > 0.0 {
            c.script_script_percent_scale_down / 100.0 / first
        } else {
            0.71
        };
        let mut s = self.base;
        for l in 1..=level.min(16) {
            s *= match l {
                1 => first,
                2 => second,
                _ => 0.71,
            };
        }
        s
    }

    /// Font units to output units at the style's size.
    fn k(&self, st: Style, fu: f32) -> f32 {
        fu * self.size(st.level) / self.f.upem
    }

    fn node(&self, n: &Node, st: Style, emb: Emb) -> MBox {
        let mut st = st;
        if let Some(v) = n.attr("mathvariant").and_then(Variant::parse) {
            st.variant = Some(v);
        }
        let c = &n.children;
        match (n.kind, c.len()) {
            (Kind::Mi | Kind::Mn | Kind::Mtext, _) => self.token(n, st),
            (Kind::Mo, _) => self.mo(n, st, emb),
            (Kind::Mspace, _) => self.space(n, st),
            (Kind::Mfrac, 2) => self.frac(&c[0], &c[1], st),
            (Kind::Msqrt, _) => self.radical(c, None, st),
            (Kind::Mroot, 2) => self.radical(&c[..1], Some(&c[1]), st),
            (Kind::Msub, 2) => self.scripts(&c[0], Some(&c[1]), None, st, emb),
            (Kind::Msup, 2) => self.scripts(&c[0], None, Some(&c[1]), st, emb),
            (Kind::Msubsup, 3) => self.scripts(&c[0], Some(&c[1]), Some(&c[2]), st, emb),
            (Kind::Munder, 2) => self.underover(&c[0], Some(&c[1]), None, st, emb),
            (Kind::Mover, 2) => self.underover(&c[0], None, Some(&c[1]), st, emb),
            (Kind::Munderover, 3) => self.underover(&c[0], Some(&c[1]), Some(&c[2]), st, emb),
            (Kind::Mtable, _) => self.table(n, st),
            (Kind::Mpadded, _) => self.padded(n, st, emb),
            (Kind::Mphantom, _) => {
                let mut b = self.row(c, st, emb);
                b.items.clear();
                b
            }
            // math, mrow, mtr/mtd outside a table, unknown elements, and
            // elements with the wrong number of children lay out as a row.
            _ => self.row(c, st, emb),
        }
    }

    fn row(&self, kids: &[Node], st: Style, emb: Emb) -> MBox {
        match kids {
            [] => return MBox::default(),
            [only] => return self.node(only, st, emb),
            _ => {}
        }
        let inflow: Vec<usize> = (0..kids.len())
            .filter(|&i| !is_space_like(&kids[i]))
            .collect();
        let form = |i: usize| {
            if inflow.len() < 2 {
                Form::Infix
            } else if Some(&i) == inflow.first() {
                Form::Prefix
            } else if Some(&i) == inflow.last() {
                Form::Postfix
            } else {
                Form::Infix
            }
        };
        let stretchy: Vec<bool> = kids
            .iter()
            .map(|k| self.stretches(k, true, false))
            .collect();
        let mut boxes: Vec<Option<MBox>> = vec![None; kids.len()];
        let (mut ascent, mut descent) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (i, k) in kids.iter().enumerate() {
            if !stretchy[i] {
                let b = self.node(
                    k,
                    st,
                    Emb {
                        form: form(i),
                        ..NO_EMB
                    },
                );
                ascent = ascent.max(b.ascent);
                descent = descent.max(b.descent);
                boxes[i] = Some(b);
            }
        }
        let stretch = if ascent.is_finite() && descent.is_finite() {
            Stretch::Vertical { ascent, descent }
        } else {
            Stretch::None
        };
        let mut out = MBox::default();
        let mut x = 0.0;
        // MathML Core: the italic correction of a slanted child is added
        // before the next child unless that child is slanted too.
        let mut previous_italic = 0.0;
        for (i, k) in kids.iter().enumerate() {
            let b = match boxes[i].take() {
                Some(b) => b,
                None => self.node(
                    k,
                    st,
                    Emb {
                        form: form(i),
                        stretch,
                        accent: false,
                    },
                ),
            };
            let slanted = b.op.is_none() && b.italic != 0.0;
            if !slanted {
                x += previous_italic;
            }
            let (l, r) = b.op.map_or((0.0, 0.0), |o| (o.lspace, o.rspace));
            x += l;
            let w = b.width;
            previous_italic = if slanted { b.italic } else { 0.0 };
            out.place(b, x, 0.0);
            x += w + r;
        }
        out.width = x + previous_italic;
        out.italic = previous_italic;
        out
    }

    /// Whether `n` is an embellished operator that stretches along an axis.
    /// An accent is checked in the combining form it is drawn with.
    fn stretches(&self, n: &Node, vertical: bool, accent: bool) -> bool {
        let Some(mo) = core_mo(n) else {
            return false;
        };
        let text = operator_text(&mo.text);
        if !opdict::lookup(text, Form::Infix).has(STRETCHY) {
            return false;
        }
        single_char(text)
            .and_then(|c| {
                let a = if accent { accent_form(c) } else { c };
                self.f.glyph(a).or_else(|| self.f.glyph(c))
            })
            .is_some_and(|g| self.f.can_stretch(g, vertical))
    }

    fn token(&self, n: &Node, st: Style) -> MBox {
        let variant = st
            .variant
            .unwrap_or(if n.kind == Kind::Mi && n.text.chars().count() == 1 {
                Variant::Italic
            } else {
                Variant::Normal
            });
        let text: String = n.text.chars().map(|c| variant.map(c)).collect();
        let ssty = st.level.min(2);
        self.text_box(&text, st, ssty, variant)
    }

    /// Shapes `text` with the math font; characters it lacks become fallback
    /// text runs.
    fn text_box(&self, text: &str, st: Style, ssty: u32, variant: Variant) -> MBox {
        let size = self.size(st.level);
        let s = size / self.f.upem;
        let mut out = MBox::default();
        let mut pen = 0.0;
        let mut glyphs = 0;
        let mut texts = 0;
        let mut last_glyph = None;
        // Split into runs the font has and runs it lacks.
        let mut runs: Vec<(bool, String)> = Vec::new();
        for c in text.chars() {
            if is_invisible(c) {
                continue;
            }
            let has = self.f.glyph(c).is_some() || c == ' ' || c == '\u{A0}';
            match runs.last_mut() {
                Some((h, r)) if *h == has => r.push(c),
                _ => runs.push((has, c.to_string())),
            }
        }
        for (has, run) in runs {
            if has {
                for g in self.shape(&run, ssty) {
                    out.items.push(Item::Glyph {
                        gid: g.gid,
                        x: pen + g.dx * s,
                        y: g.dy * s,
                        size,
                    });
                    if let Some(ink) = self.f.ink(g.gid) {
                        out.ascent = out.ascent.max((ink.y_max + g.dy) * s);
                        out.descent = out.descent.max(-(ink.y_min + g.dy) * s);
                    }
                    pen += g.advance * s;
                    glyphs += 1;
                    last_glyph = Some(g.gid);
                }
            } else {
                let w: f32 = run.chars().map(fallback_advance).sum::<f32>() * size;
                out.items.push(Item::Text {
                    text: run,
                    x: pen,
                    y: 0.0,
                    w,
                    size,
                    bold: variant.is_bold(),
                    italic: variant.is_italic(),
                });
                out.ascent = out.ascent.max(0.75 * size);
                out.descent = out.descent.max(0.25 * size);
                pen += w;
                texts += 1;
                last_glyph = None;
            }
        }
        out.width = pen;
        if let Some(g) = last_glyph {
            out.italic = self.f.italic(g) * s;
        }
        if glyphs == 1 && texts == 0 {
            out.char_like = true;
            out.top_accent = last_glyph.and_then(|g| self.f.top_accent(g)).map(|t| t * s);
        }
        out
    }

    fn shape(&self, text: &str, ssty: u32) -> Vec<Shaped> {
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(text);
        buf.set_direction(rustybuzz::Direction::LeftToRight);
        buf.guess_segment_properties();
        let features = if ssty > 0 {
            vec![rustybuzz::Feature::new(
                rustybuzz::ttf_parser::Tag::from_bytes(b"ssty"),
                ssty,
                ..,
            )]
        } else {
            Vec::new()
        };
        let out = rustybuzz::shape(&self.f.face, &features, buf);
        out.glyph_infos()
            .iter()
            .zip(out.glyph_positions())
            .map(|(info, pos)| Shaped {
                gid: u16::try_from(info.glyph_id).unwrap_or(0),
                dx: pos.x_offset as f32,
                dy: pos.y_offset as f32,
                advance: pos.x_advance as f32,
            })
            .collect()
    }

    fn mo(&self, n: &Node, st: Style, emb: Emb) -> MBox {
        let mut text = operator_text(&n.text).to_string();
        if let Some(v) = st.variant {
            text = text.chars().map(|c| v.map(c)).collect();
        }
        let entry = opdict::lookup(&text, emb.form);
        let size = self.size(st.level);
        let largeop = entry.has(LARGEOP);
        // As in TeX (and Firefox), operators in scripts get no spacing,
        // except large operators.
        let (lspace, rspace) = if st.level > 0 && !largeop {
            (0.0, 0.0)
        } else {
            (
                f32::from(entry.lspace) * size / 18.0,
                f32::from(entry.rspace) * size / 18.0,
            )
        };
        let mut glyph_char = single_char(&text);
        if emb.accent {
            glyph_char = glyph_char.map(|c| {
                let a = accent_form(c);
                if self.f.glyph(a).is_some() { a } else { c }
            });
        }
        let glyph = glyph_char.and_then(|c| self.f.glyph(c));
        let mut b = None;
        if let Some(g) = glyph {
            if largeop && st.display {
                let target = self.f.c.display_operator_min_height;
                if let Some(s) = self.f.stretch(g, target, true) {
                    let axis = self.k(st, self.f.c.axis_height);
                    b = Some(self.vertical(&s, axis, st));
                }
            } else if entry.has(STRETCHY) {
                match emb.stretch {
                    Stretch::Vertical { ascent, descent } if self.f.can_stretch(g, true) => {
                        let axis = self.k(st, self.f.c.axis_height);
                        let (target, center) = if entry.has(SYMMETRIC) {
                            let h = (ascent - axis).max(descent + axis);
                            (2.0 * h, axis)
                        } else {
                            (ascent + descent, (ascent - descent) / 2.0)
                        };
                        let target = self.to_fu(st, target);
                        if target > self.f.natural(g, true)
                            && let Some(s) = self.f.stretch(g, target, true)
                        {
                            b = Some(self.vertical(&s, center, st));
                        }
                    }
                    Stretch::Horizontal(w) if self.f.can_stretch(g, false) => {
                        let target = self.to_fu(st, w);
                        if target > self.f.natural(g, false)
                            && let Some(s) = self.f.stretch(g, target, false)
                        {
                            b = Some(self.horizontal(&s, st));
                        }
                    }
                    _ => {}
                }
            }
            if b.is_none() && emb.accent {
                let s = Stretched {
                    parts: vec![crate::font::Part {
                        glyph: g,
                        offset: 0.0,
                    }],
                    size: 0.0,
                    italic: 0.0,
                    single: true,
                };
                b = Some(self.horizontal(&s, st));
            }
        }
        let mut b = b.unwrap_or_else(|| {
            let ssty = if largeop || entry.has(STRETCHY) {
                0
            } else {
                st.level.min(2)
            };
            self.text_box(&text, st, ssty, Variant::Normal)
        });
        b.op = Some(OpInfo {
            lspace,
            rspace,
            largeop,
        });
        b
    }

    fn to_fu(&self, st: Style, v: f32) -> f32 {
        v * self.f.upem / self.size(st.level)
    }

    /// A vertically stretched glyph centred at `center`.
    fn vertical(&self, s: &Stretched, center: f32, st: Style) -> MBox {
        let size = self.size(st.level);
        let k = size / self.f.upem;
        let mut out = MBox {
            italic: s.italic * k,
            ..MBox::default()
        };
        if s.single {
            let g = s.parts[0].glyph;
            let ink = self.f.ink(g).unwrap_or_default();
            let dy = center - (ink.y_min + ink.y_max) / 2.0 * k;
            out.items.push(Item::Glyph {
                gid: g,
                x: 0.0,
                y: dy,
                size,
            });
            out.ascent = ink.y_max * k + dy;
            out.descent = -(ink.y_min * k + dy);
            out.width = self.f.advance(g) * k;
            out.char_like = true;
        } else {
            let total = s.size * k;
            let bottom = center - total / 2.0;
            for p in &s.parts {
                let ink = self.f.ink(p.glyph).unwrap_or_default();
                out.items.push(Item::Glyph {
                    gid: p.glyph,
                    x: 0.0,
                    y: bottom + (p.offset - ink.y_min) * k,
                    size,
                });
                out.width = out.width.max(self.f.advance(p.glyph) * k);
            }
            out.ascent = bottom + total;
            out.descent = -bottom;
        }
        out
    }

    /// A horizontally stretched glyph on the baseline. A glyph with no
    /// advance (a combining accent) is measured by its ink.
    fn horizontal(&self, s: &Stretched, st: Style) -> MBox {
        let size = self.size(st.level);
        let k = size / self.f.upem;
        let mut out = MBox::default();
        if s.single {
            let g = s.parts[0].glyph;
            let ink = self.f.ink(g).unwrap_or_default();
            let adv = self.f.advance(g);
            let (x, w) = if adv > 0.0 {
                (0.0, adv)
            } else {
                (-ink.x_min, ink.x_max - ink.x_min)
            };
            out.items.push(Item::Glyph {
                gid: g,
                x: x * k,
                y: 0.0,
                size,
            });
            out.width = w * k;
            out.ascent = ink.y_max * k;
            out.descent = -ink.y_min * k;
            out.top_accent = self.f.top_accent(g).map(|t| (t + x) * k);
            out.char_like = true;
        } else {
            for p in &s.parts {
                let ink = self.f.ink(p.glyph).unwrap_or_default();
                out.items.push(Item::Glyph {
                    gid: p.glyph,
                    x: p.offset * k,
                    y: 0.0,
                    size,
                });
                out.ascent = out.ascent.max(ink.y_max * k);
                out.descent = out.descent.max(-ink.y_min * k);
            }
            out.width = s.size * k;
        }
        out
    }

    fn frac(&self, num: &Node, den: &Node, st: Style) -> MBox {
        let inner = if st.display {
            Style {
                display: false,
                ..st
            }
        } else {
            st.script()
        };
        let n = self.node(num, inner, NO_EMB);
        let d = self.node(den, inner.cramp(), NO_EMB);
        let c = &self.f.c;
        // Parameters use the size of the fraction itself.
        let k = |v: f32| self.k(st, v);
        let t = k(c.fraction_rule_thickness);
        let axis = k(c.axis_height);
        let (shift_up, shift_down, gap_num, gap_den) = if st.display {
            (
                k(c.fraction_numerator_display_style_shift_up),
                k(c.fraction_denominator_display_style_shift_down),
                k(c.fraction_num_display_style_gap_min),
                k(c.fraction_denom_display_style_gap_min),
            )
        } else {
            (
                k(c.fraction_numerator_shift_up),
                k(c.fraction_denominator_shift_down),
                k(c.fraction_numerator_gap_min),
                k(c.fraction_denominator_gap_min),
            )
        };
        let up = shift_up.max(gap_num + axis + t / 2.0 + n.descent);
        let down = shift_down.max(gap_den + d.ascent + t / 2.0 - axis);
        // MathML Core: `mfrac { padding-inline: 1px }`, taking the base font
        // size as 16px.
        let pad = self.base / 16.0;
        let inner_w = n.width.max(d.width);
        let width = inner_w + 2.0 * pad;
        let mut out = MBox::default();
        let (nw, dw) = (n.width, d.width);
        out.place(n, (width - nw) / 2.0, up);
        out.place(d, (width - dw) / 2.0, -down);
        out.items.push(Item::Rule {
            x: pad,
            y: axis - t / 2.0,
            w: inner_w,
            h: t,
        });
        out.ascent = out.ascent.max(axis + t / 2.0);
        out.descent = out.descent.max(t / 2.0 - axis);
        out.width = width;
        out
    }

    fn radical(&self, base: &[Node], index: Option<&Node>, st: Style) -> MBox {
        let b = self.row(base, st.cramp(), NO_EMB);
        let c = &self.f.c;
        let k = |v: f32| self.k(st, v);
        let t = k(c.radical_rule_thickness);
        let gap = k(if st.display {
            c.radical_display_style_vertical_gap
        } else {
            c.radical_vertical_gap
        });
        let top = b.ascent + gap + t;
        let target = b.ascent + b.descent + gap + t;
        let mut rad = MBox::default();
        if let Some(s) = self
            .f
            .glyph('\u{221A}')
            .and_then(|g| self.f.stretch(g, self.to_fu(st, target), true))
        {
            let h = if s.single {
                self.f
                    .ink(s.parts[0].glyph)
                    .map_or(0.0, |i| i.y_max - i.y_min)
                    * self.size(st.level)
                    / self.f.upem
            } else {
                k(s.size)
            };
            rad = self.vertical(&s, top - h / 2.0, st);
        }
        let mut out = MBox::default();
        let mut x = 0.0;
        if let Some(index) = index {
            let ist = Style {
                display: false,
                level: st.level.saturating_add(2),
                cramped: true,
                variant: st.variant,
            };
            let ib = self.node(index, ist, NO_EMB);
            let height = rad.ascent + rad.descent;
            let raise = c.radical_degree_bottom_raise_percent / 100.0 * height - rad.descent;
            let before = k(c.radical_kern_before_degree).max(0.0);
            let after = k(c.radical_kern_after_degree);
            let iw = ib.width;
            out.place(ib, before, raise);
            x = (before + iw + after).max(0.0);
        }
        let rw = rad.width;
        out.place(rad, x, 0.0);
        x += rw;
        let bw = b.width;
        out.place(b, x, 0.0);
        out.items.push(Item::Rule {
            x,
            y: top - t,
            w: bw,
            h: t,
        });
        out.ascent = out.ascent.max(top + k(c.radical_extra_ascender));
        out.width = x + bw;
        out
    }

    fn scripts(
        &self,
        base: &Node,
        sub: Option<&Node>,
        sup: Option<&Node>,
        st: Style,
        emb: Emb,
    ) -> MBox {
        let b = self.node(base, st, emb);
        let script = st.script();
        let sub = sub.map(|n| self.node(n, script.cramp(), NO_EMB));
        let sup = sup.map(|n| self.node(n, script, NO_EMB));
        self.attach_scripts(b, sub, sup, st)
    }

    fn attach_scripts(&self, b: MBox, sub: Option<MBox>, sup: Option<MBox>, st: Style) -> MBox {
        let c = &self.f.c;
        let k = |v: f32| self.k(st, v);
        let largeop = b.op.is_some_and(|o| o.largeop);
        // The OpenType MATH spec checks the baseline drops only for bases
        // that are boxes or extended shapes, not for single glyphs.
        let (drop_sub, drop_sup) = if b.char_like && !largeop {
            (f32::NEG_INFINITY, f32::NEG_INFINITY)
        } else {
            (
                b.descent + k(c.subscript_baseline_drop_min),
                b.ascent - k(c.superscript_baseline_drop_max),
            )
        };
        let mut u = sub.as_ref().map_or(0.0, |s| {
            k(c.subscript_shift_down)
                .max(s.ascent - k(c.subscript_top_max))
                .max(drop_sub)
        });
        let mut v = sup.as_ref().map_or(0.0, |s| {
            let shift = if st.cramped {
                c.superscript_shift_up_cramped
            } else {
                c.superscript_shift_up
            };
            k(shift)
                .max(s.descent + k(c.superscript_bottom_min))
                .max(drop_sup)
        });
        if let (Some(sb), Some(sp)) = (&sub, &sup) {
            let gap = (v - sp.descent) - (sb.ascent - u);
            let min = k(c.sub_superscript_gap_min);
            if gap < min {
                u += min - gap;
                let psi = k(c.superscript_bottom_max_with_subscript) - (v - sp.descent);
                if psi > 0.0 {
                    v += psi;
                    u -= psi;
                }
            }
        }
        let italic = b.italic;
        let (sup_x, sub_x) = if largeop {
            (b.width, b.width - italic)
        } else {
            (b.width + italic, b.width)
        };
        let mut out = MBox {
            op: b.op,
            ..MBox::default()
        };
        let mut width = b.width;
        out.place(b, 0.0, 0.0);
        if let Some(s) = sub {
            width = width.max(sub_x + s.width);
            out.place(s, sub_x, -u);
        }
        if let Some(s) = sup {
            width = width.max(sup_x + s.width);
            out.place(s, sup_x, v);
        }
        out.width = width + k(c.space_after_script);
        out
    }

    fn underover(
        &self,
        base: &Node,
        under: Option<&Node>,
        over: Option<&Node>,
        st: Style,
        emb: Emb,
    ) -> MBox {
        let base_entry = core_mo(base).map(|m| opdict::lookup(operator_text(&m.text), emb.form));
        if !st.display && base_entry.is_some_and(|e| e.has(MOVABLELIMITS)) {
            return self.scripts(base, under, over, st, emb);
        }
        let accent = |n: Option<&Node>| {
            n.is_some_and(|n| n.kind == Kind::Mo && opdict::is_accent(operator_text(&n.text)))
        };
        let over_accent = accent(over);
        let under_accent = accent(under);
        let base_st = if over_accent { st.cramp() } else { st };
        let over_st = if over_accent { st.cramp() } else { st.script() };
        let under_st = if under_accent {
            st.cramp()
        } else {
            st.script().cramp()
        };

        // Lay out what does not stretch horizontally, then stretch the rest
        // to the widest. An accent over a single glyph keeps its own size.
        let base_stretches = self.stretches(base, false, false);
        let mut b = (!base_stretches).then(|| self.node(base, base_st, emb));
        let single_base = b.as_ref().is_some_and(|b| b.char_like);
        let over_stretches = over.is_some_and(|o| self.stretches(o, false, over_accent));
        let under_stretches = under.is_some_and(|u| self.stretches(u, false, under_accent));
        let script_emb = |is_accent: bool| Emb {
            accent: is_accent,
            ..NO_EMB
        };
        let mut o = over
            .filter(|_| !over_stretches)
            .map(|n| self.node(n, over_st, script_emb(over_accent)));
        let mut u = under
            .filter(|_| !under_stretches)
            .map(|n| self.node(n, under_st, script_emb(under_accent)));
        let widest = [&b, &o, &u]
            .iter()
            .filter_map(|x| x.as_ref().map(|x| x.width))
            .fold(f32::NEG_INFINITY, f32::max);
        let stretch = if widest.is_finite() {
            Stretch::Horizontal(widest)
        } else {
            Stretch::None
        };
        if b.is_none() {
            b = Some(self.node(base, base_st, Emb { stretch, ..emb }));
        }
        if o.is_none() {
            o = over.map(|n| {
                let s = if over_accent && single_base {
                    Stretch::None
                } else {
                    stretch
                };
                self.node(
                    n,
                    over_st,
                    Emb {
                        stretch: s,
                        ..script_emb(over_accent)
                    },
                )
            });
        }
        if u.is_none() {
            u = under.map(|n| {
                self.node(
                    n,
                    under_st,
                    Emb {
                        stretch,
                        ..script_emb(under_accent)
                    },
                )
            });
        }
        let b = b.unwrap_or_default();
        let c = &self.f.c;
        let k = |v: f32| self.k(st, v);
        let largeop = b.op.is_some_and(|o| o.largeop);
        // MathML Core uses the stretch stack parameters when the base is a
        // horizontally stretched operator (a labelled arrow).
        let stack = base_stretches;
        let italic = if largeop { b.italic } else { 0.0 };

        let mut parts: Vec<(MBox, f32, f32)> = Vec::new();
        let mut extra_up = 0.0;
        let mut extra_down = 0.0;
        if let Some(o) = o {
            let y = if over_accent {
                (b.ascent - k(c.accent_base_height)).max(0.0)
            } else if largeop {
                b.ascent
                    + (k(c.upper_limit_gap_min) + o.descent).max(k(c.upper_limit_baseline_rise_min))
            } else if stack {
                (b.ascent + k(c.stretch_stack_gap_below_min) + o.descent)
                    .max(k(c.stretch_stack_top_shift_up))
            } else {
                extra_up = k(c.overbar_extra_ascender);
                b.ascent + k(c.overbar_vertical_gap) + o.descent
            };
            let x = if over_accent {
                let bt = b.top_accent.unwrap_or(b.width / 2.0);
                let ot = o.top_accent.unwrap_or(o.width / 2.0);
                bt - ot
            } else {
                (b.width - o.width) / 2.0 + italic / 2.0
            };
            parts.push((o, x, y));
        }
        if let Some(u) = u {
            let y = if largeop {
                -(b.descent
                    + (k(c.lower_limit_gap_min) + u.ascent).max(k(c.lower_limit_baseline_drop_min)))
            } else if stack {
                -(b.descent + k(c.stretch_stack_gap_above_min) + u.ascent)
                    .max(k(c.stretch_stack_bottom_shift_down))
            } else {
                extra_down = k(c.underbar_extra_descender);
                -(b.descent + k(c.underbar_vertical_gap) + u.ascent)
            };
            let x = (b.width - u.width) / 2.0 - italic / 2.0;
            parts.push((u, x, y));
        }
        let min_x = parts.iter().map(|p| p.1).fold(0.0f32, f32::min);
        let mut out = MBox {
            op: b.op,
            ..MBox::default()
        };
        let mut right = b.width - min_x;
        let base_width = b.width;
        let base_italic = b.italic;
        out.place(b, -min_x, 0.0);
        for (p, x, y) in parts {
            right = right.max(x - min_x + p.width);
            out.place(p, x - min_x, y);
        }
        out.width = right;
        out.ascent += extra_up;
        out.descent += extra_down;
        if right <= base_width - min_x + 1e-3 && !largeop {
            out.italic = base_italic;
        }
        out
    }

    fn table(&self, n: &Node, st: Style) -> MBox {
        let cst = Style {
            display: false,
            ..st
        };
        let rows: Vec<Vec<MBox>> = n
            .children
            .iter()
            .map(|r| match r.kind {
                Kind::Mtr => r
                    .children
                    .iter()
                    .map(|cell| match cell.kind {
                        Kind::Mtd => self.row(&cell.children, cst, NO_EMB),
                        _ => self.node(cell, cst, NO_EMB),
                    })
                    .collect(),
                Kind::Mtd => vec![self.row(&r.children, cst, NO_EMB)],
                _ => vec![self.node(r, cst, NO_EMB)],
            })
            .collect();
        let ncols = rows.iter().map(Vec::len).max().unwrap_or(0);
        let mut col_w = vec![0.0f32; ncols];
        for r in &rows {
            for (j, cell) in r.iter().enumerate() {
                col_w[j] = col_w[j].max(cell.width);
            }
        }
        let size = self.size(st.level);
        let pad_x = 0.4 * size;
        let pad_y = 0.5 * self.k(st, self.f.c.x_height);
        let row_metrics: Vec<(f32, f32)> = rows
            .iter()
            .map(|r| {
                r.iter().fold((0.0f32, 0.0f32), |(a, d), c| {
                    (a.max(c.ascent), d.max(c.descent))
                })
            })
            .collect();
        // MathML Core: `mtd { padding: 0.5ex 0.4em }`.
        let pad_top = |_: usize| pad_y;
        let pad_bottom = |_: usize| pad_y;
        let pad_left = |_: usize| pad_x;
        let pad_right = |_: usize| pad_x;
        let height: f32 = row_metrics
            .iter()
            .enumerate()
            .map(|(i, (a, d))| a + d + pad_top(i) + pad_bottom(i))
            .sum();
        let width: f32 = col_w
            .iter()
            .enumerate()
            .map(|(j, w)| w + pad_left(j) + pad_right(j))
            .sum();
        let axis = self.k(st, self.f.c.axis_height);
        let mut out = MBox::default();
        let mut y = height / 2.0 + axis;
        for (i, r) in rows.into_iter().enumerate() {
            let (a, d) = row_metrics[i];
            let baseline = y - pad_top(i) - a;
            let mut x = 0.0;
            for (j, cell) in r.into_iter().enumerate() {
                x += pad_left(j);
                let cw = cell.width;
                out.place(cell, x + (col_w[j] - cw) / 2.0, baseline);
                x += col_w[j] + pad_right(j);
            }
            y = baseline - d - pad_bottom(i);
        }
        out.ascent = out.ascent.max(height / 2.0 + axis);
        out.descent = out.descent.max(height / 2.0 - axis);
        out.width = width;
        out
    }

    fn space(&self, n: &Node, st: Style) -> MBox {
        let len = |name: &str| {
            n.attr(name)
                .and_then(|v| self.length(v, st, 0.0))
                .unwrap_or(0.0)
        };
        MBox {
            width: len("width").max(0.0),
            ascent: len("height"),
            descent: len("depth"),
            ..MBox::default()
        }
    }

    fn padded(&self, n: &Node, st: Style, emb: Emb) -> MBox {
        let inner = self.row(&n.children, st, emb);
        let dim = |name: &str, current: f32| match n.attr(name) {
            Some(v) => {
                let v = v.trim();
                let (rel, body) = match v.chars().next() {
                    Some(sign @ ('+' | '-')) => (Some(sign), &v[1..]),
                    _ => (None, v),
                };
                match self.length(body, st, current) {
                    Some(l) => match rel {
                        Some('+') => current + l,
                        Some(_) => current - l,
                        None => l,
                    },
                    None => current,
                }
            }
            None => current,
        };
        let width = dim("width", inner.width).max(0.0);
        let ascent = dim("height", inner.ascent);
        let descent = dim("depth", inner.descent);
        let lspace = dim("lspace", 0.0);
        let voffset = dim("voffset", 0.0);
        let op = inner.op;
        let mut out = MBox::default();
        out.place(inner, lspace, voffset);
        out.width = width;
        out.ascent = ascent;
        out.descent = descent;
        out.op = op;
        out
    }

    /// Parses a MathML length. `reference` is what percentages and unitless
    /// numbers multiply.
    fn length(&self, s: &str, st: Style, reference: f32) -> Option<f32> {
        let s = s.trim();
        let em = self.size(st.level);
        let named = match s {
            "veryverythinmathspace" => Some(1.0),
            "verythinmathspace" => Some(2.0),
            "thinmathspace" => Some(3.0),
            "mediummathspace" => Some(4.0),
            "thickmathspace" => Some(5.0),
            "verythickmathspace" => Some(6.0),
            "veryverythickmathspace" => Some(7.0),
            _ => None,
        };
        if let Some(n) = named {
            return Some(n / 18.0 * em);
        }
        let split = s
            .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
            .unwrap_or(s.len());
        let (num, unit) = s.split_at(split);
        let num: f32 = num.parse().ok().filter(|v: &f32| v.is_finite())?;
        let v = match unit.trim() {
            "em" => num * em,
            "ex" => num * self.k(st, self.f.c.x_height),
            "px" => num,
            "pt" => num * 4.0 / 3.0,
            "pc" => num * 16.0,
            "in" => num * 96.0,
            "cm" => num * 96.0 / 2.54,
            "mm" => num * 96.0 / 25.4,
            "%" => num / 100.0 * reference,
            "" => num * reference,
            _ => return None,
        };
        Some(v.clamp(-MAX_EM * em, MAX_EM * em))
    }
}

struct Shaped {
    gid: u16,
    dx: f32,
    dy: f32,
    advance: f32,
}
