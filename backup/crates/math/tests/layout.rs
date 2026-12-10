use inza_math::{GlyphItem, MathDisplay, MathItem, MathLayout, layout};
use rustybuzz::ttf_parser::{Face, GlyphId};

const SIZE: f32 = 20.0;

fn face() -> Face<'static> {
    Face::parse(inza_math::font_data(), 0).unwrap()
}

fn axis_height() -> f32 {
    let f = face();
    let c = f.tables().math.unwrap().constants.unwrap();
    f32::from(c.axis_height().value) * SIZE / f32::from(f.units_per_em())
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

/// Ink box of a glyph item in layout coordinates: (left, top, right, bottom).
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

fn rules(l: &MathLayout) -> Vec<&inza_math::RuleItem> {
    l.items
        .iter()
        .filter_map(|i| match i {
            MathItem::Rule(r) => Some(r),
            _ => None,
        })
        .collect()
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

#[test]
fn fraction_bar_is_centered_on_the_math_axis() {
    for display in ["inline", "block"] {
        let l = layout(
            &format!(r#"<math display="{display}"><mfrac><mi>a</mi><mrow><mi>b</mi><mo>+</mo><mi>c</mi></mrow></mfrac></math>"#),
            SIZE,
        )
        .unwrap();
        let bars = rules(&l);
        assert_eq!(bars.len(), 1);
        let bar = bars[0];
        let center = bar.y + bar.height / 2.0;
        assert!(
            close(l.baseline - center, axis_height()),
            "{display}: bar centre {} above baseline, axis {}",
            l.baseline - center,
            axis_height()
        );
        // Numerator above the bar, denominator below, both centred on it.
        let g = glyphs(&l);
        let num = ink(g[0]);
        let den_left = ink(g[1]).0;
        let den_right = ink(g[g.len() - 1]).2;
        assert!(num.3 < bar.y, "numerator overlaps the bar");
        assert!(g[1..].iter().all(|d| ink(d).1 > bar.y + bar.height));
        let bar_mid = bar.x + bar.width / 2.0;
        assert!(((num.0 + num.2) / 2.0 - bar_mid).abs() < SIZE * 0.1);
        assert!(((den_left + den_right) / 2.0 - bar_mid).abs() < SIZE * 0.1);
    }
}

#[test]
fn superscript_is_raised_and_smaller() {
    let l = layout("<math><msup><mi>x</mi><mn>2</mn></msup></math>", SIZE).unwrap();
    let g = glyphs(&l);
    assert_eq!(g.len(), 2);
    let (base, sup) = (g[0], g[1]);
    assert!(close(base.y, l.baseline));
    assert!(
        sup.y < base.y - SIZE * 0.25,
        "superscript not raised: {sup:?}"
    );
    assert!(sup.font_size < base.font_size);
    assert!(sup.x > base.x);

    let l = layout("<math><msub><mi>x</mi><mn>2</mn></msub></math>", SIZE).unwrap();
    let g = glyphs(&l);
    assert!(g[1].y > g[0].y + SIZE * 0.1, "subscript not lowered");

    // With both, the scripts do not collide.
    let l = layout(
        "<math><msubsup><mi>x</mi><mn>2</mn><mn>3</mn></msubsup></math>",
        SIZE,
    )
    .unwrap();
    let g = glyphs(&l);
    let (sub, sup) = (ink(g[1]), ink(g[2]));
    assert!(
        sup.3 < sub.1,
        "superscript bottom {} below subscript top {}",
        sup.3,
        sub.1
    );
}

#[test]
fn stretchy_parentheses_are_taller_than_the_fraction() {
    let l = layout(
        r#"<math display="block"><mrow><mo>(</mo><mfrac><mrow><mi>x</mi><mo>+</mo><mn>1</mn></mrow><mrow><msup><mi>y</mi><mn>2</mn></msup><mo>-</mo><mn>1</mn></mrow></mfrac><mo>)</mo></mrow></math>"#,
        SIZE,
    )
    .unwrap();
    let bar = rules(&l)[0];
    let g = glyphs(&l);
    let (left, inner): (Vec<&&GlyphItem>, Vec<&&GlyphItem>) = g.iter().partition(|g| g.x < bar.x);
    let inner: Vec<&&GlyphItem> = inner
        .into_iter()
        .filter(|g| g.x < bar.x + bar.width)
        .collect();
    let span = |gs: &[&&GlyphItem]| {
        gs.iter().fold((f32::MAX, f32::MIN), |(t, b), g| {
            let i = ink(g);
            (t.min(i.1), b.max(i.3))
        })
    };
    let (paren_top, paren_bottom) = span(&left);
    let (frac_top, frac_bottom) = span(&inner);
    assert!(
        paren_top <= frac_top,
        "paren top {paren_top} below fraction top {frac_top}"
    );
    assert!(
        paren_bottom >= frac_bottom,
        "paren bottom {paren_bottom} above fraction bottom {frac_bottom}"
    );
    // The default glyph is not used: the parenthesis grew.
    assert!(left.iter().all(|g| g.glyph_id != glyph_of('(')));
    assert!(paren_bottom - paren_top > SIZE * 1.5);

    // Without a tall sibling the parenthesis keeps its normal glyph.
    let l = layout("<math><mo>(</mo><mi>x</mi><mo>)</mo></math>", SIZE).unwrap();
    assert_eq!(glyphs(&l)[0].glyph_id, glyph_of('('));
}

#[test]
fn phantom_draws_nothing_but_takes_space() {
    let phantom = layout(
        "<math><mphantom><mi>x</mi><mo>+</mo><mi>y</mi></mphantom></math>",
        SIZE,
    )
    .unwrap();
    let visible = layout("<math><mi>x</mi><mo>+</mo><mi>y</mi></math>", SIZE).unwrap();
    assert!(phantom.items.is_empty());
    assert!(phantom.width > SIZE);
    assert!(close(phantom.width, visible.width));
    assert!(close(phantom.ascent, visible.ascent));

    let l = layout(
        "<math><mi>a</mi><mphantom><mi>b</mi></mphantom><mi>c</mi></math>",
        SIZE,
    )
    .unwrap();
    let g = glyphs(&l);
    assert_eq!(g.len(), 2);
    assert!(
        g[1].x - g[0].x > SIZE * 0.8,
        "phantom did not reserve space"
    );
}

#[test]
fn subsuperscript_gap_moves_the_superscript_up_first() {
    // Glyph 0 is the surd, glyph 1 the base `z`. Offsets are below the
    // base's baseline (positive: lower).
    let offset = |html: &str, i: usize| {
        let l = layout(html, SIZE).unwrap();
        let g = glyphs(&l);
        g[i].y - g[1].y
    };
    let sub_alone = offset(
        "<math><msqrt><msub><mi>z</mi><mi>x</mi></msub></msqrt></math>",
        2,
    );
    let sup_alone = offset(
        "<math><msqrt><msup><mi>z</mi><mn>2</mn></msup></msqrt></math>",
        2,
    );
    let both = "<math><msqrt><msubsup><mi>z</mi><mi>x</mi><mn>2</mn></msubsup></msqrt></math>";
    let (sub, sup) = (offset(both, 2), offset(both, 3));
    // Cramped, a superscript `2` sits low and comes closer to the subscript
    // than SubSuperscriptGapMin. The rule moves the superscript up first, as
    // far as SuperscriptBottomMaxWithSubscript allows, and the subscript
    // down only by the rest. Here the superscript has room, so the
    // subscript stays where it is without a superscript.
    assert!(
        close(sub, sub_alone),
        "subscript moved: {sub} vs {sub_alone}"
    );
    assert!(
        sup < sup_alone - 0.01,
        "superscript not raised: {sup} vs {sup_alone} without a subscript"
    );
}

#[test]
fn radical_centers_a_short_base_in_its_surd() {
    let f = face();
    let c = f.tables().math.unwrap().constants.unwrap();
    let gap = f32::from(c.radical_vertical_gap().value) * SIZE / f32::from(f.units_per_em());
    // A base 0.2em high: the smallest surd is taller than it needs.
    let l = layout(
        r#"<math><msqrt><mspace width="1em" height="0.2em" depth="0"/></msqrt></math>"#,
        SIZE,
    )
    .unwrap();
    let bar = rules(&l)[0];
    let surd = ink(glyphs(&l)[0]);
    let above = l.baseline - (bar.y + bar.height) - 0.2 * SIZE - gap;
    let below = surd.3 - l.baseline;
    assert!(below > 0.5, "the surd is not taller than needed: {below}");
    assert!(
        (above - below).abs() < 0.05,
        "extra height {above} above the base, {below} below"
    );
}

#[test]
fn radical_overbar_covers_the_content() {
    let l = layout(
        "<math><msqrt><mi>x</mi><mo>+</mo><mn>1</mn></msqrt></math>",
        SIZE,
    )
    .unwrap();
    let bar = rules(&l)[0];
    let g = glyphs(&l);
    let radical = g[0];
    for content in &g[1..] {
        let i = ink(content);
        assert!(i.1 > bar.y + bar.height, "content above the overbar");
        assert!(i.0 >= bar.x - 0.01 && i.0 < bar.x + bar.width);
    }
    // The radical sign reaches the overbar.
    assert!((ink(radical).1 - bar.y).abs() < SIZE * 0.05);
}

#[test]
fn display_style_enlarges_large_operators_and_moves_limits() {
    let src = |d: &str| {
        format!(
            r#"<math display="{d}"><munderover><mo>∑</mo><mi>i</mi><mi>n</mi></munderover><mi>i</mi></math>"#
        )
    };
    let block = layout(&src("block"), SIZE).unwrap();
    let inline = layout(&src("inline"), SIZE).unwrap();
    assert_eq!(block.display, MathDisplay::Block);
    assert_eq!(inline.display, MathDisplay::Inline);
    let sum = glyph_of('∑');
    assert_ne!(
        glyphs(&block)[0].glyph_id,
        sum,
        "display sum uses a larger variant"
    );
    assert_eq!(glyphs(&inline)[0].glyph_id, sum);
    // Block: limits centred above and below. Inline: limits become scripts.
    let b = glyphs(&block);
    let op = ink(b[0]);
    let (over, under) = (ink(b[1]), ink(b[2]));
    assert!(under.1 > op.3 && over.3 < op.1);
    let i = glyphs(&inline);
    assert!(
        i[1].x > ink(i[0]).2 - SIZE * 0.1,
        "inline limits are to the right"
    );
}

#[test]
fn stretchy_accent_widens_over_a_wide_base() {
    let narrow = layout("<math><mover><mi>x</mi><mo>^</mo></mover></math>", SIZE).unwrap();
    let wide = layout(
        "<math><mover><mrow><mi>x</mi><mo>+</mo><mi>y</mi><mo>+</mo><mi>z</mi></mrow><mo>^</mo></mover></math>",
        SIZE,
    )
    .unwrap();
    let hat = |l: &MathLayout| {
        let g = glyphs(l);
        let top = g
            .iter()
            .min_by(|a, b| ink(a).1.total_cmp(&ink(b).1))
            .unwrap();
        let i = ink(top);
        i.2 - i.0
    };
    assert!(hat(&wide) > hat(&narrow) * 2.0);
}

#[test]
fn table_cells_form_a_grid() {
    let l = layout(
        "<math><mtable><mtr><mtd><mn>1</mn></mtd><mtd><mn>2</mn></mtd></mtr><mtr><mtd><mn>3</mn></mtd><mtd><mn>4</mn></mtd></mtr></mtable></math>",
        SIZE,
    )
    .unwrap();
    let g = glyphs(&l);
    assert_eq!(g.len(), 4);
    assert!(close(g[0].y, g[1].y) && close(g[2].y, g[3].y));
    assert!(close(g[0].x, g[2].x) && close(g[1].x, g[3].x));
    assert!(g[2].y > g[0].y && g[1].x > g[0].x);
    // The table is centred on the math axis.
    assert!(close((l.ascent - l.descent) / 2.0, axis_height()));
}

#[test]
fn mathvariants_and_auto_italic() {
    let l = layout(
        r#"<math><mi>x</mi><mi>sin</mi><mi mathvariant="double-struck">R</mi><mi mathvariant="normal">x</mi></math>"#,
        SIZE,
    )
    .unwrap();
    let ids: Vec<u16> = glyphs(&l).iter().map(|g| g.glyph_id).collect();
    assert_eq!(ids[0], glyph_of('\u{1D465}'));
    assert_eq!(&ids[1..4], &[glyph_of('s'), glyph_of('i'), glyph_of('n')]);
    assert_eq!(ids[4], glyph_of('ℝ'));
    assert_eq!(ids[5], glyph_of('x'));
}

#[test]
fn missing_characters_become_fallback_text() {
    let l = layout(
        "<math><mi>x</mi><mo>=</mo><mtext>速度 ok</mtext></math>",
        SIZE,
    )
    .unwrap();
    let texts: Vec<_> = l
        .items
        .iter()
        .filter_map(|i| match i {
            MathItem::Text(t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].text, "速度");
    assert!(close(texts[0].width, 2.0 * SIZE));
    assert!(close(texts[0].y, l.baseline));
    // The Latin part after it is still drawn with the math font, after it.
    let last = glyphs(&l).into_iter().last().unwrap();
    assert!(last.x > texts[0].x + texts[0].width);
}

#[test]
fn scale_follows_font_size() {
    let src = "<math><mfrac><mn>1</mn><mn>2</mn></mfrac></math>";
    let a = layout(src, 10.0).unwrap();
    let b = layout(src, 20.0).unwrap();
    assert!(close(b.width, 2.0 * a.width));
    assert!(close(b.ascent, 2.0 * a.ascent));
    assert!(close(b.descent, 2.0 * a.descent));
    assert!(close(b.baseline, 2.0 * a.baseline));
    assert_eq!(a.items.len(), b.items.len());
    assert!(!a.items.is_empty());
    for (x, y) in a.items.iter().zip(&b.items) {
        let scaled = match (x, y) {
            (MathItem::Glyph(x), MathItem::Glyph(y)) => {
                x.glyph_id == y.glyph_id
                    && close(y.x, 2.0 * x.x)
                    && close(y.y, 2.0 * x.y)
                    && close(y.font_size, 2.0 * x.font_size)
            }
            (MathItem::Rule(x), MathItem::Rule(y)) => {
                close(y.x, 2.0 * x.x)
                    && close(y.y, 2.0 * x.y)
                    && close(y.width, 2.0 * x.width)
                    && close(y.height, 2.0 * x.height)
            }
            (MathItem::Text(x), MathItem::Text(y)) => {
                x.text == y.text
                    && close(y.x, 2.0 * x.x)
                    && close(y.y, 2.0 * x.y)
                    && close(y.width, 2.0 * x.width)
                    && close(y.font_size, 2.0 * x.font_size)
            }
            _ => false,
        };
        assert!(scaled, "{x:?} at 10 vs {y:?} at 20");
    }
}

#[test]
fn errors() {
    assert!(matches!(
        layout("<math><mi>x</math>", SIZE),
        Err(inza_math::MathError::Parse { .. })
    ));
    assert_eq!(
        layout("<mrow/>", SIZE).unwrap_err(),
        inza_math::MathError::NotMath
    );
}

#[test]
fn svg_renders_outlines() {
    let l = layout("<math><msqrt><mi>x</mi></msqrt></math>", SIZE).unwrap();
    let svg = inza_math::svg::to_svg(&l);
    assert!(svg.starts_with("<svg"));
    assert!(svg.matches("<path").count() == 2);
    assert!(svg.contains("<rect x="));
}
