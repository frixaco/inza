//! The MathML layout engine on arbitrary input and font sizes.
//!
//! The input is a font size selector and a string: raw text, or (with a
//! leading 0x00 byte) a sequence of tokens from a MathML vocabulary,
//! optionally repeated (0x01) to reach huge and deeply nested input. It
//! checks: no panic and no timeout, every number in the output finite,
//! positive glyph sizes, output size bounded relative to the input, and the
//! SVG painter on the result.
#![no_main]

use inza_math::{MathItem, layout, svg};
use libfuzzer_sys::fuzz_target;

const TOKENS: &[&str] = &[
    "<math>",
    "</math>",
    "<math display=\"block\">",
    "<mrow>",
    "</mrow>",
    "<mi>",
    "</mi>",
    "<mn>",
    "</mn>",
    "<mo>",
    "</mo>",
    "<mtext>",
    "</mtext>",
    "<mspace/>",
    "<mfrac>",
    "</mfrac>",
    "<msqrt>",
    "</msqrt>",
    "<mroot>",
    "</mroot>",
    "<msub>",
    "</msub>",
    "<msup>",
    "</msup>",
    "<msubsup>",
    "</msubsup>",
    "<munder>",
    "</munder>",
    "<mover>",
    "</mover>",
    "<munderover>",
    "</munderover>",
    "<mtable>",
    "</mtable>",
    "<mtr>",
    "</mtr>",
    "<mtd>",
    "</mtd>",
    "<mpadded>",
    "</mpadded>",
    "<mphantom>",
    "</mphantom>",
    "<semantics>",
    "</semantics>",
    "<mo stretchy=\"true\">",
    "<mo>(</mo>",
    "<mo>)</mo>",
    "<mo>[</mo>",
    "<mo>{</mo>",
    "<mo>|</mo>",
    "<mo>∑</mo>",
    "<mo>∫</mo>",
    "<mo>→</mo>",
    "<mo>^</mo>",
    "<mo>¯</mo>",
    "<mo>⏞</mo>",
    "<mo>-</mo>",
    "<mo>'</mo>",
    "<mo>√</mo>",
    "<mo>‖</mo>",
    "<mi>x</mi>",
    "<mn>2</mn>",
    "<mi mathvariant=\"double-struck\">R</mi>",
    "<mi mathvariant=\"bold-fraktur\">",
    "<mi mathvariant=\"script\">",
    "mathvariant=\"bold\"",
    "<mspace width=\"1000em\" height=\"1000em\" depth=\"1000em\"/>",
    "<mspace width=\"-1e30em\" height=\"1e38px\" depth=\"NaNem\"/>",
    "<mspace width=\"infinityem\" height=\"-0\" depth=\"+.5ex\"/>",
    "<mpadded width=\"+1000em\" height=\"+1000em\" depth=\"+1000em\" lspace=\"-1000em\" voffset=\"1000em\">",
    "<mpadded width=\"200%\" height=\"-50%\" depth=\"1e9\" voffset=\"-1e9em\">",
    "<mpadded height=\"+thickmathspace\" width=\"-veryverythickmathspace\">",
    " width=\"",
    " height=\"",
    " depth=\"",
    " lspace=\"",
    " voffset=\"",
    "\"",
    "'",
    "=",
    "em",
    "ex",
    "px",
    "pt",
    "%",
    "-",
    "+",
    "1e38",
    "1000",
    "0.0",
    "NaN",
    "inf",
    "&lt;",
    "&amp;",
    "&#x221A;",
    "&#0;",
    "&#x110000;",
    "&#xD800;",
    "&InvisibleTimes;",
    "&nbsp;",
    "&bogus;",
    "&",
    "<!--",
    "-->",
    "<![CDATA[",
    "]]>",
    "<?xml version=\"1.0\"?>",
    "<!DOCTYPE math>",
    "<",
    ">",
    "/>",
    "</",
    " ",
    "\n",
    "\u{feff}",
    "\u{2061}",
    "x",
    "é",
    "私",
    "😀",
    "\u{301}",
    "\u{1d400}",
    "a:mi",
    "<m:math>",
    "</m:math>",
    "<mo>⟨</mo>",
    "<mo>⌈</mo>",
    "<mo>/</mo>",
    "<mo largeop=\"true\">",
    "<mo movablelimits=\"false\">",
    "<mo>lim</mo>",
    "<mo>&#x2192;</mo>",
];

fn input(data: &[u8]) -> Option<String> {
    let (&first, rest) = data.split_first()?;
    let decode = |bytes: &[u8]| -> String {
        let mut out = String::new();
        let mut raw = Vec::new();
        for &b in bytes {
            if (b as usize) < TOKENS.len() && b < 0xc0 {
                out.push_str(&String::from_utf8_lossy(&raw));
                raw.clear();
                out.push_str(TOKENS[b as usize]);
            } else {
                raw.push(b);
            }
        }
        out.push_str(&String::from_utf8_lossy(&raw));
        out
    };
    Some(match first {
        0x00 => decode(rest),
        0x01 => {
            let (&n, body) = rest.split_first()?;
            let unit = decode(body);
            let times = 1 + n as usize * 16;
            if unit.is_empty() || unit.len() * times > 1 << 18 {
                return None;
            }
            // `<math>` around the repeated body, so it parses.
            format!("<math>{}</math>", unit.repeat(times))
        }
        _ => String::from_utf8_lossy(data).into_owned(),
    })
}

const SIZES: &[f32] = &[
    16.0,
    0.0,
    -0.0,
    -16.0,
    f32::NAN,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::MIN_POSITIVE,
    1e-30,
    1e4,
    1e9,
    f32::MAX,
];

fuzz_target!(|data: &[u8]| {
    let Some((&size_byte, rest)) = data.split_first() else {
        return;
    };
    let Some(src) = input(rest) else { return };
    let size = SIZES[size_byte as usize % SIZES.len()];
    let Ok(l) = layout(&src, size) else { return };
    let ok = |v: f32| v.is_finite();
    assert!(ok(l.font_size) && l.font_size > 0.0);
    assert!(ok(l.width) && ok(l.ascent) && ok(l.descent) && ok(l.baseline));
    for item in &l.items {
        match item {
            MathItem::Glyph(g) => {
                assert!(
                    ok(g.x) && ok(g.y) && ok(g.font_size) && g.font_size > 0.0,
                    "{g:?}"
                )
            }
            MathItem::Rule(r) => assert!(ok(r.x) && ok(r.y) && ok(r.width) && ok(r.height)),
            MathItem::Text(t) => {
                assert!(ok(t.x) && ok(t.y) && ok(t.width) && ok(t.font_size) && t.font_size > 0.0);
                assert!(!t.text.is_empty());
            }
        }
    }
    // Each byte of input yields at most a bounded number of items (a
    // stretched operator is the largest: an assembly of glyph parts).
    assert!(
        l.items.len() <= 64 + 1000 * src.len(),
        "{} items from {} bytes",
        l.items.len(),
        src.len()
    );
    let svg = svg::to_svg(&l);
    assert!(svg.starts_with("<svg") && svg.ends_with("</svg>\n"));
    // The serialized layout is what FFI and WASM consumers receive.
    let json = serde_json::to_string(&l).expect("layout JSON");
    let back: inza_math::MathLayout = serde_json::from_str(&json).expect("layout JSON parses");
    assert_eq!(back.items.len(), l.items.len());
});
