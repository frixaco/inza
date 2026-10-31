//! Random and malformed input never panics, and every number in the output
//! is finite.

use inza_math::{MathItem, MathLayout, layout};

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn check(l: &MathLayout) {
    let ok = |v: f32| v.is_finite();
    assert!(ok(l.width) && ok(l.ascent) && ok(l.descent) && ok(l.baseline));
    for item in &l.items {
        match item {
            MathItem::Glyph(g) => {
                assert!(ok(g.x) && ok(g.y) && ok(g.font_size) && g.font_size > 0.0)
            }
            MathItem::Rule(r) => assert!(ok(r.x) && ok(r.y) && ok(r.width) && ok(r.height)),
            MathItem::Text(t) => assert!(ok(t.x) && ok(t.y) && ok(t.width) && ok(t.font_size)),
        }
    }
}

#[test]
fn mutated_input_never_panics() {
    let mut rng = Rng(42);
    let seeds = [
        r#"<math display="block"><mfrac><mrow><mo>-</mo><mi>b</mi></mrow><msqrt><msup><mi>b</mi><mn>2</mn></msup></msqrt></mfrac></math>"#,
        r#"<math><mrow><mo>(</mo><mtable><mtr><mtd><mi>a</mi></mtd></mtr></mtable><mo>)</mo></mrow></math>"#,
        r#"<math><munderover><mo>∑</mo><mi>i</mi><mi>n</mi></munderover><mover><mi>x</mi><mo>^</mo></mover></math>"#,
    ];
    let junk = [
        "<", ">", "/", "&", ";", "\"", "'", "=", "<math>", "</mrow>", "&#", "x", "é", "<!--", "]]>",
    ];
    for _ in 0..1000 {
        let seed = seeds[rng.below(seeds.len())];
        let mut chars: Vec<char> = seed.chars().collect();
        for _ in 0..1 + rng.below(4) {
            let pos = rng.below(chars.len() + 1);
            match rng.below(3) {
                0 if pos < chars.len() => {
                    chars.remove(pos);
                }
                1 => {
                    let j = junk[rng.below(junk.len())];
                    for (k, c) in j.chars().enumerate() {
                        chars.insert(pos + k, c);
                    }
                }
                _ => chars.truncate(pos),
            }
        }
        let s: String = chars.into_iter().collect();
        if let Ok(l) = layout(&s, 16.0) {
            check(&l);
        }
    }
}

/// `depth` nested `tag` elements inside `math`, each with an `mi` first.
/// The innermost `mi` is element number `depth + 2` from the root.
fn nested(tag: &str, depth: usize) -> String {
    let mut s = String::from("<math>");
    for _ in 0..depth {
        s.push_str(&format!("<{tag}><mi>x</mi>"));
    }
    for _ in 0..depth {
        s.push_str(&format!("</{tag}>"));
    }
    s.push_str("</math>");
    s
}

#[test]
fn deep_nesting_is_bounded() {
    for tag in ["mrow", "msqrt", "mfrac", "msup", "mtable", "mover"] {
        check(&layout(&nested(tag, 50), 16.0).unwrap_or_else(|e| panic!("{tag}: {e}")));
        assert_eq!(
            layout(&nested(tag, 500), 16.0),
            Err(inza_math::MathError::TooDeep),
            "{tag}"
        );
    }
    // The parser accepts 128 nested elements (MAX_DEPTH) and no more.
    check(&layout(&nested("mrow", 126), 16.0).unwrap());
    assert_eq!(
        layout(&nested("mrow", 127), 16.0),
        Err(inza_math::MathError::TooDeep)
    );
}

#[test]
fn huge_and_odd_sizes() {
    let src = r#"<math><mrow><mo>(</mo><mspace height="1000em" depth="1000em" width="1e9em"/><mo>)</mo></mrow></math>"#;
    // Sizes that are not finite or not positive become 16; sizes clamp to 1e4.
    let at_16 = layout(src, 16.0).unwrap();
    for size in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let l = layout(src, size).unwrap();
        check(&l);
        assert_eq!(l, at_16, "{size}");
    }
    let at_max = layout(src, 1e4).unwrap();
    let l = layout(src, 1e9).unwrap();
    check(&l);
    assert_eq!(l, at_max);
    assert_eq!(l.font_size, 1e4);
    let l = layout(src, 1e-6).unwrap();
    check(&l);
    assert_eq!(l.font_size, 1e-6);
}

// ---- Properties -------------------------------------------------------------

use proptest::prelude::*;

const LEAVES: &[&str] = &[
    "<mi>x</mi>",
    "<mn>2</mn>",
    "<mo>(</mo>",
    "<mo>)</mo>",
    "<mo>|</mo>",
    "<mo>-</mo>",
    "<mo>∑</mo>",
    "<mo>∫</mo>",
    "<mo>→</mo>",
    "<mo>^</mo>",
    "<mo>¯</mo>",
    "<mtext>私 😀 é</mtext>",
    "<mi mathvariant=\"double-struck\">R</mi>",
    "<mspace width=\"1000em\" height=\"1000em\" depth=\"-1e30em\"/>",
    "<mspace width=\"-5em\" height=\"NaNem\" depth=\"1e38px\"/>",
    "<mi></mi>",
];

const PROP_CONTAINERS: &[&str] = &[
    "mrow",
    "mfrac",
    "msqrt",
    "mroot",
    "msub",
    "msup",
    "msubsup",
    "munder",
    "mover",
    "munderover",
    "mtable",
    "mtr",
    "mtd",
    "mpadded",
    "mphantom",
    "semantics",
];

const PROP_ATTRS: &[&str] = &[
    "",
    "",
    " mathvariant=\"bold\"",
    " width=\"+1000em\" height=\"200%\" depth=\"-1e9\" voffset=\"1e38px\" lspace=\"-5em\"",
    " height=\"+1000em\" depth=\"+1000em\"",
];

fn mathml() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        prop::sample::select(LEAVES).prop_map(str::to_string),
        "[a-z0-9]{0,3}".prop_map(|t| format!("<mi>{t}</mi>")),
    ];
    leaf.prop_recursive(8, 96, 4, |inner| {
        (
            prop::sample::select(PROP_CONTAINERS),
            prop::collection::vec(inner, 0..5),
            prop::sample::select(PROP_ATTRS),
        )
            .prop_map(|(tag, kids, attrs)| format!("<{tag}{attrs}>{}</{tag}>", kids.concat()))
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// Any tree at any font size lays out with finite numbers, and the
    /// output grows at most linearly with the input.
    #[test]
    fn layout_is_finite_for_any_tree_and_size(body in mathml(), block: bool, size: f32) {
        let display = if block { " display=\"block\"" } else { "" };
        let src = format!("<math{display}>{body}</math>");
        let l = layout(&src, size).unwrap();
        check(&l);
        prop_assert!(l.items.len() <= 64 + 1000 * src.len());
        let svg = inza_math::svg::to_svg(&l);
        prop_assert!(svg.ends_with("</svg>\n"));
    }
}

#[test]
fn many_stretched_fences_are_fast() {
    // Each fence stretched to a 2000em row used to try every extender count
    // up to the limit, building the whole assembly each time.
    let src = format!(
        "<math><mrow><mspace height=\"1000em\" depth=\"1000em\"/>{}</mrow></math>",
        "<mo>(</mo>".repeat(1500)
    );
    let l = layout(&src, 16.0).unwrap();
    check(&l);
    // Each fence is at most one assembly: its top and bottom pieces and at
    // most 400 copies of its extender (MAX_REPEATS in src/font.rs).
    assert!(l.items.len() <= 1500 * (2 + 400), "{} items", l.items.len());
}
