//! The card tree (DECK_DESIGN §7, §8, §11 Rendering) for structured notes
//! of every type, with HTML built from tricky fragments, arbitrary text,
//! cloze spans, and unique marker characters.
//!
//! For every variant, both sides, typed answers on and off, it checks:
//!
//! - no panic and no timeout; the card serializes to JSON (and back when
//!   every coordinate is finite);
//! - on the front of cloze card `cN`, no text of a `cN` answer is in the
//!   tree, and on the back every answer text is;
//! - content that is back-only (answers, extra, personal, other masks'
//!   answers, typed expected answers, `side: back` media) is absent from
//!   the front, and `side: front` media is absent from the back;
//! - every MathML string in the tree lays out;
//! - `compare_typed` keeps its contract for arbitrary text.
//!
//! A marker is one private-use character of plane 15 or 16 (stripped from
//! every arbitrary string), so it cannot be split by highlighting or
//! whitespace handling and can only come from where it was written.
#![no_main]

use std::collections::HashMap;

use arbitrary::{Arbitrary, Unstructured};
use inza_render::{
    Card, Cloze, Content, DiffKind, Hide, Mask, Media, MediaKind, MediaSide, Note, NoteBody,
    Occlusion, OcclusionImage, Part, Point, PromptResponse, RenderOptions, Shape, Side,
    card_variants, compare_typed, render_card,
};
use libfuzzer_sys::fuzz_target;
use serde_json::Value;

const FRAGMENTS: &[&str] = &[
    "<p>",
    "</p>",
    "<b>",
    "</b>",
    "<i>x</i>",
    "<br>",
    "<hr>",
    "</span>",
    "<span>",
    "<span title=\"tt\">",
    "<ruby>",
    "<rt>",
    "</rt>",
    "<rp>(</rp>",
    "</ruby>",
    "<math><mi>x</mi></math>",
    "<math display=\"block\"><mfrac><mi>a</mi><mn>2</mn></mfrac></math>",
    "<math>",
    "</math>",
    "<mi>",
    "</mi>",
    "<mo>(</mo>",
    "<mtext>",
    "<mtable><mtr><mtd>",
    "<table>",
    "<tr>",
    "<td colspan=\"1000\" rowspan=\"0\">",
    "<th rowspan=\"65534\">",
    "</table>",
    "<caption>",
    "<thead>",
    "<tfoot>",
    "<ul>",
    "<ol reversed start=\"-9223372036854775807\">",
    "<ol type=\"I\" start=\"3999\">",
    "<ol type=\"a\" start=\"9223372036854775807\">",
    "<li value=\"-1\">",
    "<li>",
    "</ol>",
    "</ul>",
    "<dl><dt>",
    "<dd>",
    "<div>",
    "</div>",
    "</dl>",
    "<pre>",
    "</pre>",
    "<pre><code data-language=\"rust\">",
    "<pre><code data-language=\"python\">",
    "<pre><code data-language=\"html\">",
    "<pre><code data-language=\"perl\">",
    "<pre><code data-language=\"ruby\">",
    "<pre><code data-language=\"latex\">",
    "<pre><code data-language=\"yaml\">",
    "<pre><code data-language=\"md\">",
    "<pre><code data-language=\"ts\">",
    "<pre><code data-language=\"c++\">",
    "<pre><code data-language=\"sh\">",
    "<pre><code data-language=\"sql\">",
    "<pre><code data-language=\"haskell\">",
    "<pre><code data-language=\"erlang\">",
    "</code></pre>",
    "<code>",
    "</code>",
    "<a href=\"https://e.x/\">",
    "</a>",
    "<mark style=\"background-color: yellow\">",
    "</mark>",
    "<span style=\"color: red\">",
    "<h1>",
    "</h1>",
    "<h6>",
    "<blockquote>",
    "</blockquote>",
    "<sub>",
    "<sup>",
    "<kbd>",
    "<span lang=\"ar\" dir=\"rtl\">",
    "<p lang=\"ja\">",
    "&amp;",
    "&lt;",
    "&#160;",
    "&#13;",
    "\n",
    "\r\n",
    "\t",
    "  ",
    " ",
    "\u{a0}",
    "x",
    "私",
    "。",
    "?",
    "é",
    "e\u{301}",
    "<!-- c -->",
    "<script>s</script>",
    "<svg><text>t</text></svg>",
    "<template>t</template>",
    "<img src=x>",
    "<x>",
    "</x>",
    "<select><option>o</select>",
    "<b><i></b></i>",
    "\"\"\"",
    "'''",
    "/*",
    "*/",
    "#",
    "//",
    "{{",
    "}}",
    "$",
    "\\",
    "(?",
    "<<<EOF\n",
    "=begin\n",
    "0x",
    "1e309",
    "'",
    "\"",
    "`",
    "<span data-cloze=\"c1\">",
    "<span data-cloze=\"c2\" title=\"h\">",
];

fn clean(s: &str) -> String {
    s.chars().filter(|&c| (c as u32) < 0xF0000).collect()
}

#[derive(Debug, Arbitrary)]
enum Piece {
    Fragment(u8),
    Raw(String),
    Marker,
    Cloze {
        id: u8,
        hint: Option<String>,
        attrs: Option<String>,
        inner: Vec<Piece>,
    },
}

#[derive(Debug, Arbitrary)]
struct FuzzMedia {
    kind: u8,
    side: u8,
    alt: bool,
    label: bool,
    size: Option<(u32, u32)>,
}

#[derive(Debug, Arbitrary)]
struct FuzzPart {
    label: Option<String>,
    html: Option<Vec<Piece>>,
    language: Option<String>,
    media: Vec<FuzzMedia>,
}

#[derive(Debug, Arbitrary)]
enum FuzzShape {
    Rect([f64; 4]),
    Ellipse([f64; 4]),
    Polygon(Vec<(f64, f64)>),
    /// One shape repeated, for huge counts.
    Many(u16, [f64; 4]),
    ManyPoints(u16, (f64, f64)),
}

#[derive(Debug, Arbitrary)]
struct FuzzMask {
    id: String,
    answer: Vec<FuzzPart>,
    shapes: Vec<FuzzShape>,
}

#[derive(Debug, Arbitrary)]
enum FuzzBody {
    PromptResponse {
        prompt: Vec<FuzzPart>,
        answer: Vec<FuzzPart>,
        hint: Option<Vec<FuzzPart>>,
        typed: Option<Vec<Piece>>,
        reverse: Option<Vec<FuzzPart>>,
    },
    Cloze {
        text: Vec<FuzzPart>,
        extra: Option<Vec<FuzzPart>>,
        typed: bool,
    },
    Occlusion {
        prompt: Option<Vec<FuzzPart>>,
        width: u32,
        height: u32,
        masks: Vec<FuzzMask>,
        /// Extra copies of the last mask with new IDs, for huge counts.
        copies: u16,
        hide_one: bool,
        extra: Option<Vec<FuzzPart>>,
    },
}

#[derive(Debug, Arbitrary)]
struct FuzzNote {
    language: Option<String>,
    media: Vec<FuzzMedia>,
    personal: Option<Vec<FuzzPart>>,
    body: FuzzBody,
    typed_inputs: Vec<String>,
}

/// Where a marker was written.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Field {
    Prompt,
    Answer,
    Hint,
    Typed,
    Reverse,
    Text,
    Extra,
    Personal,
    OccPrompt,
    MaskAnswer(usize),
    NoteMedia,
}

struct Gen {
    next: u32,
    markers: Vec<(char, Field, MediaSide)>,
}

impl Gen {
    fn marker(&mut self, field: Field, side: MediaSide) -> Option<char> {
        let c = char::from_u32(0xF0000 + self.next)?;
        self.next += 1;
        self.markers.push((c, field, side));
        Some(c)
    }

    fn html(&mut self, pieces: &[Piece], field: Field, out: &mut String) {
        for piece in pieces {
            match piece {
                Piece::Fragment(i) => out.push_str(FRAGMENTS[*i as usize % FRAGMENTS.len()]),
                Piece::Raw(s) => out.push_str(&clean(s)),
                Piece::Marker => out.extend(self.marker(field, MediaSide::Both)),
                Piece::Cloze {
                    id,
                    hint,
                    attrs,
                    inner,
                } => {
                    out.push_str(&format!("<span data-cloze=\"c{}\"", id % 4));
                    if let Some(hint) = hint {
                        out.push_str(&format!(" title=\"{}\"", clean(hint).replace('"', "")));
                    }
                    if let Some(attrs) = attrs {
                        out.push(' ');
                        out.push_str(&clean(attrs));
                    }
                    out.push('>');
                    // Every answer has a marker.
                    out.extend(self.marker(field, MediaSide::Both));
                    self.html(inner, field, out);
                    out.push_str("</span>");
                }
            }
        }
    }

    fn media(&mut self, m: &FuzzMedia, field: Field) -> Media {
        let side = match m.side % 3 {
            0 => MediaSide::Both,
            1 => MediaSide::Front,
            _ => MediaSide::Back,
        };
        let src = format!("assets/{}", self.marker(field, side).unwrap_or('x'));
        Media {
            kind: match m.kind % 3 {
                0 => MediaKind::Image,
                1 => MediaKind::Audio,
                _ => MediaKind::Video,
            },
            src,
            alt: m.alt.then(|| "alt".to_string()),
            label: m.label.then(|| "label".to_string()),
            side,
            width: m.size.map(|s| s.0),
            height: m.size.map(|s| s.1),
        }
    }

    fn content(&mut self, parts: &[FuzzPart], field: Field) -> Content {
        Content {
            parts: parts
                .iter()
                .map(|p| Part {
                    label: p.label.as_deref().map(clean),
                    html: p.html.as_ref().map(|pieces| {
                        let mut s = String::new();
                        self.html(pieces, field, &mut s);
                        s
                    }),
                    language: p.language.as_deref().map(clean),
                    media: p.media.iter().map(|m| self.media(m, field)).collect(),
                })
                .collect(),
        }
    }
}

/// Shapes and polygon points in one note, at most.
const MAX_SHAPES: usize = 1 << 13;

/// The size of a mask's shapes: shapes plus polygon points.
fn size(shapes: &[Shape]) -> usize {
    shapes
        .iter()
        .map(|s| match s {
            Shape::Polygon { points } => 1 + points.len(),
            _ => 1,
        })
        .sum()
}

fn shapes(shapes: &[FuzzShape]) -> Vec<Shape> {
    let mut out = Vec::new();
    let mut budget = MAX_SHAPES;
    for s in shapes {
        let before = out.len();
        if budget == 0 {
            break;
        }
        match s {
            FuzzShape::Rect([x, y, w, h]) => out.push(Shape::Rect {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
            }),
            FuzzShape::Ellipse([x, y, w, h]) => out.push(Shape::Ellipse {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
            }),
            FuzzShape::Polygon(points) => out.push(Shape::Polygon {
                points: points.iter().map(|&(x, y)| Point { x, y }).collect(),
            }),
            FuzzShape::Many(n, [x, y, w, h]) => out.extend(std::iter::repeat_n(
                Shape::Rect {
                    x: *x,
                    y: *y,
                    w: *w,
                    h: *h,
                },
                *n as usize % 4096,
            )),
            FuzzShape::ManyPoints(n, (x, y)) => out.push(Shape::Polygon {
                points: vec![Point { x: *x, y: *y }; *n as usize % 8192],
            }),
        }
        budget = budget.saturating_sub(size(&out[before..]));
    }
    out
}

fn build(f: &FuzzNote) -> (Note, Gen) {
    let mut g = Gen {
        next: 0,
        markers: Vec::new(),
    };
    let body = match &f.body {
        FuzzBody::PromptResponse {
            prompt,
            answer,
            hint,
            typed,
            reverse,
        } => NoteBody::PromptResponse(PromptResponse {
            prompt: g.content(prompt, Field::Prompt),
            answer: g.content(answer, Field::Answer),
            hint: hint.as_ref().map(|h| g.content(h, Field::Hint)),
            typed: typed.as_ref().map(|t| {
                let mut s = String::new();
                g.html(t, Field::Typed, &mut s);
                s
            }),
            reverse: reverse.as_ref().map(|r| g.content(r, Field::Reverse)),
        }),
        FuzzBody::Cloze { text, extra, typed } => NoteBody::Cloze(Cloze {
            text: g.content(text, Field::Text),
            extra: extra.as_ref().map(|e| g.content(e, Field::Extra)),
            typed: *typed,
        }),
        FuzzBody::Occlusion {
            prompt,
            width,
            height,
            masks,
            copies,
            hide_one,
            extra,
        } => {
            let prompt = prompt.as_ref().map(|p| g.content(p, Field::OccPrompt));
            let mut out: Vec<Mask> = Vec::new();
            for (i, m) in masks.iter().enumerate() {
                out.push(Mask {
                    id: clean(&m.id),
                    answer: g.content(&m.answer, Field::MaskAnswer(i)),
                    shapes: shapes(&m.shapes),
                });
            }
            if let Some(last) = out.last().cloned() {
                // Every card lists every mask's shapes, so the card grows
                // with masks times shapes: keep that product bounded.
                let copies = (*copies as usize % 2048).min(MAX_SHAPES / size(&last.shapes).max(1));
                for k in 0..copies {
                    let mut copy = last.clone();
                    copy.id = format!("{}-copy{k}", last.id);
                    copy.answer = Content::html("copy");
                    out.push(copy);
                }
            }
            NoteBody::Occlusion(Occlusion {
                prompt,
                image: OcclusionImage {
                    src: "assets/i.png".into(),
                    alt: "alt".into(),
                    width: *width,
                    height: *height,
                },
                masks: out,
                hide: if *hide_one { Hide::One } else { Hide::All },
                extra: extra.as_ref().map(|e| g.content(e, Field::Extra)),
            })
        }
    };
    let media = f
        .media
        .iter()
        .map(|m| g.media(m, Field::NoteMedia))
        .collect();
    let personal = f.personal.as_ref().map(|p| g.content(p, Field::Personal));
    let note = Note {
        language: f.language.as_deref().map(clean),
        media,
        personal,
        body,
    };
    (note, g)
}

/// Every string in the card's JSON form.
fn strings(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => {
            out.push_str(s);
            out.push('\u{1}');
        }
        Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
        Value::Object(o) => o.iter().for_each(|(k, v)| {
            out.push_str(k);
            strings(v, out)
        }),
        _ => {}
    }
}

/// Where each marker of the cloze text sits in the sanitized tree: the
/// cloze ID of the answer it is in (`None` outside any answer, or in the
/// hint), and whether it is text a reader sees on the back.
fn cloze_places(note: &Note) -> HashMap<char, Vec<(Option<String>, bool)>> {
    use inza_html::Node;
    fn mark(
        s: &str,
        ctx: &Option<String>,
        shown: bool,
        out: &mut HashMap<char, Vec<(Option<String>, bool)>>,
    ) {
        for c in s.chars().filter(|&c| c as u32 >= 0xF0000) {
            out.entry(c).or_default().push((ctx.clone(), shown));
        }
    }
    fn walk(
        nodes: &[Node],
        ctx: &Option<String>,
        in_rp: bool,
        out: &mut HashMap<char, Vec<(Option<String>, bool)>>,
    ) {
        for node in nodes {
            match node {
                Node::Text(t) => mark(t, ctx, !in_rp, out),
                Node::Element(el) => {
                    let a = &el.attrs;
                    let inner = a.cloze.clone().or_else(|| ctx.clone());
                    // The hint of a cloze is shown on the front.
                    let title_ctx = if a.cloze.is_some() { ctx } else { &inner };
                    for v in [&a.title, &a.href, &a.lang, &a.code_language]
                        .into_iter()
                        .flatten()
                    {
                        mark(v, title_ctx, false, out);
                    }
                    walk(&el.children, &inner, in_rp || el.is("rp"), out);
                }
            }
        }
    }
    let mut out = HashMap::new();
    if let NoteBody::Cloze(c) = &note.body {
        for html in c.text.parts.iter().filter_map(|p| p.html.as_deref()) {
            walk(&inza_html::parse(html, true), &None, false, &mut out);
        }
    }
    out
}

fn finite_shapes(note: &Note) -> bool {
    let NoteBody::Occlusion(o) = &note.body else {
        return true;
    };
    o.masks.iter().flat_map(|m| &m.shapes).all(|s| match s {
        Shape::Rect { x, y, w, h } | Shape::Ellipse { x, y, w, h } => {
            [x, y, w, h].iter().all(|v| v.is_finite())
        }
        Shape::Polygon { points } => points.iter().all(|p| p.x.is_finite() && p.y.is_finite()),
    })
}

fn check_math(card: &Value) {
    match card {
        Value::Object(o) => {
            if let Some(Value::String(m)) = o.get("mathml") {
                if let Err(e) = inza_math::layout(m, 16.0) {
                    panic!("MathML in the card does not lay out: {m:?}: {e}");
                }
            }
            o.values().for_each(check_math);
        }
        Value::Array(a) => a.iter().for_each(check_math),
        _ => {}
    }
}

fn check_typed(typed: &str, expected: &str) {
    let c = compare_typed(typed, expected);
    let mut t = String::new();
    let mut e = String::new();
    for s in &c.segments {
        assert!(!s.text.is_empty());
        match s.kind {
            DiffKind::Same => {
                t.push_str(&s.text);
                e.push_str(&s.text);
            }
            DiffKind::Extra => t.push_str(&s.text),
            DiffKind::Missing => e.push_str(&s.text),
        }
    }
    assert_eq!(t, c.typed);
    assert_eq!(e, c.expected);
    assert_eq!(c.correct, c.typed == c.expected);
    for w in c.segments.windows(2) {
        assert_ne!(w[0].kind, w[1].kind, "segments not merged");
    }
    let r = compare_typed(expected, typed);
    assert_eq!(r.correct, c.correct);
    assert_eq!(
        (r.typed.as_str(), r.expected.as_str()),
        (c.expected.as_str(), c.typed.as_str())
    );
    assert_eq!(c.typed.trim(), c.typed);
}

/// Whether a marker from `field` may appear on this side of this card.
fn may_show(note: &Note, field: Field, media_side: MediaSide, variant: &str, side: Side) -> bool {
    let back = side == Side::Back;
    match (media_side, side) {
        (MediaSide::Front, Side::Back) | (MediaSide::Back, Side::Front) => return false,
        _ => {}
    }
    let reverse = variant == "reverse";
    match field {
        Field::Personal | Field::Extra | Field::Typed => back,
        Field::Answer => back,
        Field::Prompt => !reverse || back,
        Field::Hint => !reverse && !back,
        Field::Reverse => reverse,
        Field::Text | Field::OccPrompt | Field::NoteMedia => true,
        Field::MaskAnswer(i) => {
            let NoteBody::Occlusion(o) = &note.body else {
                return false;
            };
            back && o.masks.iter().position(|m| m.id == variant) == Some(i)
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let mut u = Unstructured::new(data);
    let Ok(f) = FuzzNote::arbitrary(&mut u) else {
        return;
    };
    let (note, gen_) = build(&f);
    let places = cloze_places(&note);
    let variants = card_variants(&note);
    // Huge mask counts: the first, the last, and one more card are enough.
    let picked: Vec<&String> = if variants.len() > 4 {
        vec![&variants[0], &variants[1], &variants[variants.len() - 1]]
    } else {
        variants.iter().collect()
    };
    for variant in picked {
        for typed_answers in [true, false] {
            let options = RenderOptions { typed_answers };
            for side in [Side::Front, Side::Back] {
                let card: Card = render_card(&note, variant, side, &options).expect("variant");
                let json = serde_json::to_string(&card).expect("card JSON");
                let value: Value = serde_json::from_str(&json).expect("card JSON parses");
                if finite_shapes(&note) {
                    let _: Card = serde_json::from_str(&json).expect("card JSON round trip");
                }
                check_math(&value);
                let mut all = String::new();
                strings(&value, &mut all);
                for &(c, field, media_side) in &gen_.markers {
                    if field == Field::Text && media_side == MediaSide::Both {
                        continue;
                    }
                    if !may_show(&note, field, media_side, variant, side) {
                        assert!(
                            !all.contains(c),
                            "{field:?} marker U+{:X} on the {side:?} of {variant:?}",
                            c as u32
                        );
                    }
                }
                if matches!(note.body, NoteBody::Cloze(_)) {
                    for (c, at) in &places {
                        let secret = at.iter().all(|(ctx, _)| ctx.as_deref() == Some(variant));
                        if side == Side::Front && secret {
                            assert!(
                                !all.contains(*c),
                                "answer of {variant} on the front: U+{:X}",
                                *c as u32
                            );
                        }
                        if side == Side::Back && at.iter().any(|(_, shown)| *shown) {
                            assert!(
                                all.contains(*c),
                                "answer text missing on the back: U+{:X}",
                                *c as u32
                            );
                        }
                    }
                }
                for slot in &card.typed {
                    assert_eq!(slot.expected.is_some(), side == Side::Back);
                    if let Some(expected) = &slot.expected {
                        for t in f.typed_inputs.iter().take(4) {
                            check_typed(t, expected);
                        }
                    }
                }
                if !typed_answers {
                    assert!(card.typed.is_empty());
                }
            }
        }
    }
    for pair in f.typed_inputs.chunks(2).take(8) {
        if let [a, b] = pair {
            check_typed(a, b);
        }
    }
});
