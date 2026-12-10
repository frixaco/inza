//! Layout contracts `layout.rs` does not cover: script levels of fractions,
//! fraction bar width, the radical index, under/over on ordinary bases,
//! table columns, stretchy bars, spaces, and fallbacks for empty, unknown,
//! and malformed input.

use inza_math::{GlyphItem, MathItem, MathLayout, RuleItem, layout};
use rustybuzz::ttf_parser::{Face, GlyphId};

const SIZE: f32 = 20.0;

fn face() -> Face<'static> {
    Face::parse(inza_math::font_data(), 0).unwrap()
}

fn glyphs(l: &MathLayout) -> Vec<&GlyphItem> {
    l.items
        .iter()
        .filter_map(|i| match i {
            MathItem::Glyph(g) => Some(g),
            _ => None,
        })
        .collect()
}

fn rules(l: &MathLayout) -> Vec<&RuleItem> {
    l.items
        .iter()
        .filter_map(|i| match i {
            MathItem::Rule(r) => Some(r),
            _ => None,
        })
        .collect()
}

/// Ink box (left, top, right, bottom) of a glyph item.
fn ink(g: &GlyphItem) -> (f32, f32, f32, f32) {
    let f = face();
    let k = g.font_size / f32::from(f.units_per_em());
    let b = f.glyph_bounding_box(GlyphId(g.glyph_id)).unwrap();
    (
        g.x + f32::from(b.x_min) * k,
        g.y - f32::from(b.y_max) * k,
        g.x + f32::from(b.x_max) * k,
        g.y - f32::from(b.y_min) * k,
    )
}

fn glyph_of(c: char) -> u16 {
    face().glyph_index(c).unwrap().0
}

fn lay(src: &str) -> MathLayout {
    layout(src, SIZE).unwrap_or_else(|e| panic!("{src}: {e}"))
}

#[track_caller]
fn finite(l: &MathLayout) {
    assert!(l.width.is_finite() && l.ascent.is_finite() && l.descent.is_finite());
    assert!(l.width >= 0.0, "negative width {}", l.width);
    for g in glyphs(l) {
        assert!(g.x.is_finite() && g.y.is_finite() && g.font_size > 0.0);
    }
}

#[test]
fn fraction_parts_shrink_inline_but_not_in_display() {
    let src =
        |d: &str| format!(r#"<math display="{d}"><mfrac><mi>a</mi><mi>b</mi></mfrac></math>"#);
    // MathML Core: a fraction resets displaystyle for its parts; in inline
    // style that also raises the script level.
    let block = lay(&src("block"));
    assert!(glyphs(&block).iter().all(|g| g.font_size == SIZE));
    let inline = lay(&src("inline"));
    assert!(glyphs(&inline).iter().all(|g| g.font_size < SIZE));
    // A fraction inside a display fraction is in text style: its parts shrink.
    let nested = lay(
        r#"<math display="block"><mfrac><mfrac><mi>a</mi><mi>b</mi></mfrac><mi>c</mi></mfrac></math>"#,
    );
    let g = glyphs(&nested);
    assert!(g[0].font_size < SIZE && g[1].font_size < SIZE);
    assert_eq!(g[2].font_size, SIZE);
}

#[test]
fn fraction_bar_spans_the_wider_part() {
    for src in [
        "<math><mfrac><mrow><mi>x</mi><mo>+</mo><mi>y</mi><mo>+</mo><mi>z</mi></mrow><mn>2</mn></mfrac></math>",
        "<math><mfrac><mn>2</mn><mrow><mi>x</mi><mo>+</mo><mi>y</mi><mo>+</mo><mi>z</mi></mrow></mfrac></math>",
    ] {
        let l = lay(src);
        let bar = rules(&l)[0];
        let (left, right) = glyphs(&l).iter().fold((f32::MAX, f32::MIN), |(a, b), g| {
            let i = ink(g);
            (a.min(i.0), b.max(i.2))
        });
        assert!(
            bar.x <= left + 0.01 && bar.x + bar.width >= right - 0.01,
            "{src}"
        );
        assert!(l.width >= bar.x + bar.width - 0.01);
    }
}

#[test]
fn radical_index_sits_left_and_raised() {
    let l =
        lay("<math><mroot><mrow><mi>x</mi><mo>+</mo><mn>1</mn></mrow><mn>3</mn></mroot></math>");
    let bar = rules(&l)[0];
    let g = glyphs(&l);
    let index = g.iter().find(|g| g.glyph_id == glyph_of('3')).unwrap();
    assert!(index.font_size < SIZE, "the index is in script size");
    let i = ink(index);
    // Left of the overbar and of the base, and raised above the baseline.
    assert!(i.2 <= bar.x + 0.01, "index overlaps the overbar");
    assert!(i.3 < l.baseline, "index bottom {} not above baseline", i.3);
    let x = g
        .iter()
        .find(|g| g.glyph_id == glyph_of('\u{1D465}'))
        .unwrap();
    assert!(i.2 < ink(x).0, "index overlaps the base");
    // The index makes the root wider than the square root.
    let sqrt = lay("<math><msqrt><mrow><mi>x</mi><mo>+</mo><mn>1</mn></mrow></msqrt></math>");
    assert!(l.width > sqrt.width);
}

#[test]
fn under_and_over_on_an_ordinary_base_stay_under_and_over_inline() {
    // Only operators with movable limits turn into scripts in inline style.
    for (src, below) in [
        ("<math><munder><mi>x</mi><mi>y</mi></munder></math>", true),
        ("<math><mover><mi>x</mi><mi>y</mi></mover></math>", false),
    ] {
        let l = lay(src);
        let g = glyphs(&l);
        let (base, script) = (ink(g[0]), ink(g[1]));
        if below {
            assert!(script.1 > base.3, "{src}: not below");
        } else {
            assert!(script.3 < base.1, "{src}: not above");
        }
        let centre = |b: (f32, f32, f32, f32)| (b.0 + b.2) / 2.0;
        assert!(
            (centre(base) - centre(script)).abs() < SIZE * 0.15,
            "{src}: not centred"
        );
    }
    // munderover: under below, over above, both centred on the base.
    let l = lay("<math><munderover><mi>X</mi><mi>a</mi><mi>b</mi></munderover></math>");
    let find = |c: char| {
        ink(glyphs(&l)
            .into_iter()
            .find(|g| g.glyph_id == glyph_of(c))
            .unwrap())
    };
    let (base, under, over) = (find('\u{1D44B}'), find('\u{1D44E}'), find('\u{1D44F}'));
    assert!(under.1 > base.3, "under not below");
    assert!(over.3 < base.1, "over not above");
}

#[test]
fn table_columns_are_as_wide_as_their_widest_cell() {
    let l = lay(
        "<math><mtable><mtr><mtd><mn>1</mn></mtd><mtd><mi>a</mi></mtd></mtr><mtr><mtd><mn>1000</mn></mtd><mtd><mi>b</mi></mtd></mtr></mtable></math>",
    );
    let g = glyphs(&l);
    // Row 1: "1", "a"; row 2: "1", "0", "0", "0", "b".
    assert_eq!(g.len(), 7);
    let one = ink(g[0]);
    let wide = (ink(g[2]).0, ink(g[5]).2);
    // Cells are centred in their column.
    let c1 = (one.0 + one.2) / 2.0;
    let c2 = (wide.0 + wide.1) / 2.0;
    assert!((c1 - c2).abs() < SIZE * 0.1, "{c1} vs {c2}");
    // The second column starts after the widest cell of the first.
    assert!(ink(g[1]).0 > wide.1 && ink(g[6]).0 > wide.1);
    assert!((g[1].x - g[6].x).abs() < SIZE * 0.2);
}

#[test]
fn fences_stretch_and_other_operators_do_not() {
    let l = lay(
        r#"<math display="block"><mo>|</mo><mfrac><mrow><mi>x</mi><mo>+</mo><mn>1</mn></mrow><mrow><mi>y</mi><mo>-</mo><mn>1</mn></mrow></mfrac><mo>|</mo><mo>+</mo><mn>1</mn></math>"#,
    );
    let bar = rules(&l)[0];
    let g = glyphs(&l);
    // The vertical bar left of the fraction (one glyph or an assembly) grew
    // to cover the fraction.
    let (top, bottom) = g
        .iter()
        .filter(|g| ink(g).2 <= bar.x)
        .fold((f32::MAX, f32::MIN), |(t, b), g| {
            (t.min(ink(g).1), b.max(ink(g).3))
        });
    let (frac_top, frac_bottom) = g
        .iter()
        .filter(|g| g.x >= bar.x && g.x < bar.x + bar.width)
        .fold((f32::MAX, f32::MIN), |(t, b), g| {
            (t.min(ink(g).1), b.max(ink(g).3))
        });
    assert!(
        top <= frac_top && bottom >= frac_bottom,
        "bar did not stretch"
    );
    // `+` keeps its ordinary glyph.
    assert!(
        g.iter()
            .any(|g| g.glyph_id == glyph_of('+') && g.x > bar.x + bar.width)
    );
    // The same bar beside one letter keeps its ordinary glyph.
    let small = lay("<math><mo>|</mo><mi>x</mi><mo>|</mo></math>");
    assert_eq!(glyphs(&small)[0].glyph_id, glyph_of('|'));
}

#[test]
fn mspace_width_is_reserved() {
    let without = lay("<math><mi>a</mi><mi>b</mi></math>");
    let with = lay(r#"<math><mi>a</mi><mspace width="2em"/><mi>b</mi></math>"#);
    assert!((with.width - without.width - 2.0 * SIZE).abs() < 0.01);
    let g = glyphs(&with);
    assert!(g[1].x - g[0].x >= 2.0 * SIZE);
}

#[test]
fn empty_unknown_and_malformed_input_falls_back() {
    // Empty formulas and tokens: nothing to draw, no error.
    for src in [
        "<math></math>",
        "<math/>",
        "<math><mrow></mrow></math>",
        "<math><mi></mi><mo></mo><mn></mn><mtext></mtext></math>",
        "<math><mfrac><mrow/><mrow/></mfrac></math>",
        "<math><mtable></mtable></math>",
        "<math><mtable><mtr></mtr></mtable></math>",
    ] {
        let l = lay(src);
        finite(&l);
        assert!(glyphs(&l).is_empty(), "{src}");
    }
    assert_eq!(lay("<math></math>").width, 0.0);
    // An unknown element and a wrong number of children lay out as a row:
    // the content is still drawn, without the structure.
    let two = "<math><mi>x</mi><mn>2</mn></math>";
    let three = "<math><mi>x</mi><mn>2</mn><mn>3</mn></math>";
    for (src, row) in [
        ("<math><unknown><mi>x</mi><mn>2</mn></unknown></math>", two),
        (
            "<math><semantics><mi>x</mi><mn>2</mn></semantics></math>",
            two,
        ),
        (
            "<math><mfrac><mi>x</mi><mn>2</mn><mn>3</mn></mfrac></math>",
            three,
        ),
        (
            "<math><msup><mi>x</mi><mn>2</mn><mn>3</mn></msup></math>",
            three,
        ),
    ] {
        let l = lay(src);
        let row = lay(row);
        finite(&l);
        // Every child is drawn, in order: none is dropped.
        let ids: Vec<u16> = glyphs(&l).iter().map(|g| g.glyph_id).collect();
        assert_eq!(
            ids,
            glyphs(&row).iter().map(|g| g.glyph_id).collect::<Vec<_>>(),
            "{src}"
        );
        assert!(rules(&l).is_empty(), "{src}");
        assert!(
            glyphs(&l).iter().all(|g| (g.y - l.baseline).abs() < 0.01),
            "{src}"
        );
    }
    for src in [
        "<math><mfrac><mi>x</mi></mfrac></math>",
        "<math><mroot><mi>x</mi></mroot></math>",
        "<math><msub><mi>x</mi></msub></math>",
        "<math><munderover><mi>x</mi><mi>y</mi></munderover></math>",
    ] {
        let l = lay(src);
        finite(&l);
        assert!(!glyphs(&l).is_empty(), "{src}: content lost");
        assert!(rules(&l).is_empty(), "{src}");
    }
    // Unknown attributes and bad lengths are ignored.
    finite(&lay(
        r#"<math><mspace width="wide" height="-3em"/><mi foo="bar">x</mi></math>"#,
    ));
    // Text only, outside any token.
    finite(&lay("<math>x</math>"));
}
