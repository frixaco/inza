//! The safe HTML sanitizer (DECK_DESIGN §6) on arbitrary input.
//!
//! The input is either raw text or, with a leading 0x00 byte, a sequence of
//! tokens from a vocabulary of tricky markup (so the fuzzer reaches deep and
//! odd trees quickly), optionally repeated many times to reach huge and
//! deeply nested input. For both `cloze = false` and `cloze = true` it
//! checks:
//!
//! - no panic and no timeout;
//! - only allowed elements and attributes with valid values, `data-cloze`
//!   only with `cloze`, on `span`, never nested;
//! - nesting at most `MAX_DEPTH`;
//! - `parse(to_html(parse(x))) == parse(x)` and `to_html` is a fixed point;
//! - the serialized HTML has no comment, CDATA, script or foreign markup;
//! - each `math` element serializes to XML the math engine reads;
//! - `inza_render::sanitize_html` is the same, `expected_answer` works.
#![no_main]

use inza_html::{
    Element, HTML_ELEMENTS, MATHML_ELEMENTS, MATHVARIANTS, MAX_DEPTH, Node, cloze_ids,
    element_html, parse, parse_checked, policy, to_html,
};
use libfuzzer_sys::fuzz_target;

const TOKENS: &[&str] = &[
    "<p>",
    "</p>",
    "<div>",
    "</div>",
    "<span>",
    "</span>",
    "<b>",
    "</b>",
    "<i>",
    "</i>",
    "<a href=\"https://x.y\">",
    "<a href=\"javascript:alert(1)\">",
    "</a>",
    "<table>",
    "</table>",
    "<tr>",
    "</tr>",
    "<td>",
    "</td>",
    "<th colspan=\"3\" rowspan=\"0\">",
    "<tbody>",
    "<caption>",
    "<ul>",
    "<ol start=\"-5\" reversed type=\"i\">",
    "<li value=\"9223372036854775807\">",
    "</li>",
    "</ul>",
    "</ol>",
    "<dl>",
    "<dt>",
    "<dd>",
    "<ruby>",
    "<rt>",
    "<rp>",
    "</ruby>",
    "<pre>",
    "</pre>",
    "<code data-language=\"rust\">",
    "</code>",
    "<math>",
    "<math display=\"block\">",
    "</math>",
    "<mi>",
    "</mi>",
    "<mo>",
    "</mo>",
    "<mrow>",
    "</mrow>",
    "<mfrac>",
    "</mfrac>",
    "<mtext>",
    "</mtext>",
    "<semantics>",
    "<annotation-xml encoding=\"text/html\">",
    "<mglyph>",
    "<malignmark>",
    "<svg>",
    "</svg>",
    "<foreignObject>",
    "<desc>",
    "<title>",
    "<template>",
    "</template>",
    "<noscript>",
    "</noscript>",
    "<script>",
    "</script>",
    "<style>",
    "</style>",
    "<textarea>",
    "<xmp>",
    "<plaintext>",
    "<iframe>",
    "<noembed>",
    "<!--",
    "-->",
    "<!---->",
    "<![CDATA[",
    "]]>",
    "<!DOCTYPE html>",
    "<?xml ?>",
    "&amp;",
    "&lt;",
    "&gt;",
    "&quot;",
    "&#0;",
    "&#13;",
    "&#x0d;",
    "&#160;",
    "&nbsp;",
    "&#x1F600;",
    "&notin;",
    "&not",
    "\r\n",
    "\r",
    "\n",
    "\0",
    "\u{a0}",
    " ",
    "x",
    "é",
    "私",
    "<span data-cloze=\"c1\" title=\"h\">",
    "<span data-cloze=\"c2\">",
    "<span data-cloze=\"a:b\">",
    "<span style=\"color: red; background-color: blue\">",
    "<mark style=\"color:gray\">",
    "<span lang=\"ja\" dir=\"rtl\" title=\"t&quot;\">",
    "<form>",
    "</form>",
    "<select>",
    "<option>",
    "<button>",
    "<frameset>",
    "<html>",
    "<head>",
    "<body>",
    "</body>",
    "<h1>",
    "<h2>",
    "</h1>",
    "<br>",
    "</br>",
    "<hr>",
    "<img src=x>",
    "<image>",
    "<font>",
    "</font>",
    "<x>",
    "</x>",
    "<blockquote>",
    "<sub>",
    "<sup>",
    "<kbd>",
    "<object>",
    "<embed>",
    "<li>",
    "<mtd>",
    "<mtr>",
    "<mtable>",
    "<msup>",
    "<mspace/>",
    "<mi/>",
    "<math/>",
    "<nobr>",
    "<listing>",
    "</listing>",
    "<table><tr><td>",
    "<col>",
    "<colgroup>",
    "<input>",
    "<keygen>",
];

/// Raw text, or tokens (`0x00` prefix), optionally repeated (`0x01` prefix:
/// the next byte times 64 repeats of the rest).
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
            let times = 1 + n as usize * 64;
            if unit.is_empty() || unit.len() * times > 1 << 16 {
                return None;
            }
            unit.repeat(times)
        }
        _ => String::from_utf8_lossy(data).into_owned(),
    })
}

fuzz_target!(|data: &[u8]| {
    let Some(html) = input(data) else { return };
    for cloze in [false, true] {
        let parsed = parse_checked(&html, cloze);
        check_nodes(&parsed.nodes, cloze, 0, false, false);
        let ids = cloze_ids(&parsed.nodes);
        assert!(cloze || ids.is_empty(), "data-cloze without cloze");
        for id in &ids {
            assert!(policy::check_id(id).is_ok(), "{id:?}");
        }
        let out = to_html(&parsed.nodes);
        let again = parse(&out, cloze);
        assert_eq!(again, parsed.nodes, "not idempotent: {html:?} -> {out:?}");
        assert_eq!(to_html(&again), out);
        let lower = out.to_ascii_lowercase();
        for gone in [
            "<!",
            "<?",
            "<script",
            "<style",
            "<svg",
            "<template",
            "<noscript",
            "<img",
            "<iframe",
            "<textarea",
            "<title",
            "<annotation",
            "<mglyph",
            "<foreign",
            "<html",
            "<body",
        ] {
            assert!(!lower.contains(gone), "{gone} in {out:?}");
        }
        assert_eq!(inza_render::sanitize_html(&html, cloze), out);
        for math in math_elements(&parsed.nodes) {
            let xml = element_html(math);
            if let Err(e) = inza_math::layout(&xml, 16.0) {
                panic!("sanitized MathML does not lay out: {xml:?}: {e}");
            }
        }
    }
    let answer = inza_render::expected_answer(&html);
    // Collapsible whitespace (not U+00A0, which is content) is collapsed.
    let ws = [' ', '\t', '\n', '\r', '\u{c}'];
    assert!(!answer.starts_with(ws) && !answer.ends_with(ws) && !answer.contains("  "));
});

fn math_elements(nodes: &[Node]) -> Vec<&Element> {
    let mut out = Vec::new();
    for node in nodes {
        if let Node::Element(el) = node {
            if el.math {
                out.push(el);
            } else {
                out.extend(math_elements(&el.children));
            }
        }
    }
    out
}

fn check_nodes(nodes: &[Node], cloze: bool, depth: usize, in_math: bool, in_cloze: bool) {
    for (i, node) in nodes.iter().enumerate() {
        match node {
            Node::Text(text) => {
                assert!(!text.is_empty(), "empty text node");
                assert!(
                    !matches!(nodes.get(i + 1), Some(Node::Text(_))),
                    "adjacent text nodes"
                );
            }
            Node::Element(el) => {
                assert!(depth < MAX_DEPTH, "deeper than MAX_DEPTH");
                check_element(el, cloze, in_math, in_cloze);
                check_nodes(
                    &el.children,
                    cloze,
                    depth + 1,
                    el.math,
                    in_cloze || el.attrs.cloze.is_some(),
                );
            }
        }
    }
}

fn check_element(el: &Element, cloze: bool, in_math: bool, in_cloze: bool) {
    let a = &el.attrs;
    let html = !el.math;
    if el.math {
        assert!(MATHML_ELEMENTS.contains(&el.name), "{}", el.name);
        assert!(
            in_math || el.name == "math",
            "MathML {} outside math",
            el.name
        );
    } else {
        assert!(!in_math, "HTML {} inside math", el.name);
        assert!(HTML_ELEMENTS.contains(&el.name), "{}", el.name);
    }
    if let Some(lang) = &a.lang {
        assert!(policy::is_language_tag(lang), "{lang:?}");
    }
    if let Some(href) = &a.href {
        assert!(html && el.name == "a" && policy::is_link(href), "{href:?}");
        let lower = href.to_ascii_lowercase();
        assert!(
            lower.starts_with("https://")
                || lower.starts_with("http://")
                || lower.starts_with("mailto:")
        );
    }
    let ol = html && el.name == "ol";
    assert!(ol || (a.start.is_none() && !a.reversed && a.list_type.is_none()));
    assert!((html && el.name == "li") || a.value.is_none());
    let cell = html && matches!(el.name, "th" | "td");
    assert!(cell || (a.colspan.is_none() && a.rowspan.is_none() && a.scope.is_none()));
    if let Some(n) = a.colspan {
        assert!(policy::COLSPAN.contains(&(n as i64)));
    }
    if let Some(n) = a.rowspan {
        assert!(policy::ROWSPAN.contains(&(n as i64)));
    }
    match &a.code_language {
        Some(l) => assert!(html && el.name == "code" && policy::is_code_language(l)),
        None => {}
    }
    assert!(!a.display_block || (el.math && el.name == "math"));
    if let Some(v) = a.mathvariant {
        assert!(el.math && MATHVARIANTS.contains(&v));
    }
    if let Some(id) = &a.cloze {
        assert!(
            cloze && html && el.name == "span" && !in_cloze,
            "bad data-cloze"
        );
        assert!(policy::check_id(id).is_ok());
    }
    if a.color.is_some() || a.background.is_some() {
        assert!(
            html && matches!(el.name, "span" | "mark"),
            "style on {}",
            el.name
        );
    }
    if html && matches!(el.name, "br" | "hr") {
        assert!(el.children.is_empty(), "void element with children");
    }
}
