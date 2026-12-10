//! A minimal SVG painter for a [`MathLayout`], used to inspect layouts. It
//! draws glyphs with the outlines of the bundled font, so the result does not
//! depend on installed fonts (except for fallback text runs).

use std::collections::HashMap;
use std::fmt::Write;

use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};

use crate::{MathItem, MathLayout, font};

struct PathData(String);

impl OutlineBuilder for PathData {
    fn move_to(&mut self, x: f32, y: f32) {
        let _ = write!(self.0, "M{x} {y}");
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let _ = write!(self.0, "L{x} {y}");
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let _ = write!(self.0, "Q{x1} {y1} {x} {y}");
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let _ = write!(self.0, "C{x1} {y1} {x2} {y2} {x} {y}");
    }
    fn close(&mut self) {
        self.0.push('Z');
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Renders the layout as a standalone SVG document with a white background
/// and a margin of a quarter em.
pub fn to_svg(layout: &MathLayout) -> String {
    let f = font::font();
    let margin = layout.font_size * 0.25;
    let w = layout.width + 2.0 * margin;
    let h = layout.ascent + layout.descent + 2.0 * margin;
    let mut out = String::new();
    let _ = write!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"{} {} {w} {h}\">\
         <rect x=\"{}\" y=\"{}\" width=\"{w}\" height=\"{h}\" fill=\"white\"/><g fill=\"black\">",
        -margin, -margin, -margin, -margin
    );
    let mut paths: HashMap<u16, String> = HashMap::new();
    for item in &layout.items {
        match item {
            MathItem::Glyph(g) => {
                let d = paths.entry(g.glyph_id).or_insert_with(|| {
                    let mut p = PathData(String::new());
                    f.face.outline_glyph(GlyphId(g.glyph_id), &mut p);
                    p.0
                });
                if d.is_empty() {
                    continue;
                }
                let k = g.font_size / f.upem;
                let _ = write!(
                    out,
                    "<path transform=\"translate({} {}) scale({k} {})\" d=\"{d}\"/>",
                    g.x, g.y, -k
                );
            }
            MathItem::Rule(r) => {
                let _ = write!(
                    out,
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/>",
                    r.x, r.y, r.width, r.height
                );
            }
            MathItem::Text(t) => {
                let _ = write!(
                    out,
                    "<text x=\"{}\" y=\"{}\" font-size=\"{}\" font-family=\"serif\" font-weight=\"{}\" font-style=\"{}\"{}>{}</text>",
                    t.x,
                    t.y,
                    t.font_size,
                    if t.bold { "bold" } else { "normal" },
                    if t.italic { "italic" } else { "normal" },
                    if t.width > 0.0 {
                        format!(
                            " textLength=\"{}\" lengthAdjust=\"spacingAndGlyphs\"",
                            t.width
                        )
                    } else {
                        String::new()
                    },
                    escape(&t.text)
                );
            }
        }
    }
    out.push_str("</g></svg>\n");
    out
}
