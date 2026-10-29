//! The safe HTML allowlist of DECK_DESIGN §6, through the public interface:
//! the element lists are exactly the document's, every allowed element and
//! attribute survives sanitizing, and examples outside the allowlist go.

use std::collections::BTreeSet;

use inza_html::{HTML_ELEMENTS, MATHML_ELEMENTS, parse, to_html};

/// The lists as DECK_DESIGN §6 writes them.
const DOC_HTML: &str = "p br hr h1 h2 h3 h4 h5 h6 div span blockquote pre code
strong b em i u s ins del mark small sub sup kbd samp var
ul ol li dl dt dd table caption thead tbody tfoot tr th td
a ruby rt rp";
const DOC_MATHML: &str = "math mrow mi mn mo mtext mspace mfrac msqrt mroot
msub msup msubsup munder mover munderover
mtable mtr mtd mpadded mphantom";

fn clean(html: &str) -> String {
    to_html(&parse(html, false))
}

#[test]
fn element_lists_are_exactly_the_documents() {
    let set = |s: &str| {
        s.split_whitespace()
            .map(str::to_string)
            .collect::<BTreeSet<_>>()
    };
    let html: BTreeSet<String> = HTML_ELEMENTS.iter().map(|s| s.to_string()).collect();
    let math: BTreeSet<String> = MATHML_ELEMENTS.iter().map(|s| s.to_string()).collect();
    assert_eq!(html, set(DOC_HTML));
    assert_eq!(math, set(DOC_MATHML));
    assert_eq!(HTML_ELEMENTS.len(), html.len(), "duplicates");
    assert_eq!(MATHML_ELEMENTS.len(), math.len(), "duplicates");
}

/// Each allowed element written in a context where a browser keeps it,
/// with `{a}` where its attributes go.
fn contexts() -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for name in DOC_HTML.split_whitespace() {
        let html = match name {
            "br" | "hr" => format!("<{name}{{a}}>"),
            "li" => "<ul><li{a}>x</li></ul>".into(),
            "dt" | "dd" => format!("<dl><{name}{{a}}>x</{name}></dl>"),
            "caption" => {
                "<table><caption{a}>c</caption><tbody><tr><td>x</td></tr></tbody></table>".into()
            }
            "thead" | "tbody" | "tfoot" => {
                format!("<table><{name}{{a}}><tr><td>x</td></tr></{name}></table>")
            }
            "tr" => "<table><tbody><tr{a}><td>x</td></tr></tbody></table>".into(),
            "th" | "td" => {
                format!("<table><tbody><tr><{name}{{a}}>x</{name}></tr></tbody></table>")
            }
            "rt" | "rp" => format!("<ruby>私<{name}{{a}}>x</{name}></ruby>"),
            _ => format!("<{name}{{a}}>x</{name}>"),
        };
        out.push((name, html));
    }
    for name in DOC_MATHML.split_whitespace() {
        let html = match name {
            "math" => "<math{a}><mi>x</mi></math>".into(),
            "mspace" => "<math><mspace{a}></mspace></math>".into(),
            "mfrac" | "mroot" | "msub" | "msup" | "munder" | "mover" => {
                format!("<math><{name}{{a}}><mi>x</mi><mn>2</mn></{name}></math>")
            }
            "msubsup" | "munderover" => {
                format!("<math><{name}{{a}}><mi>x</mi><mn>1</mn><mn>2</mn></{name}></math>")
            }
            "mtable" => "<math><mtable{a}><mtr><mtd><mi>x</mi></mtd></mtr></mtable></math>".into(),
            "mtr" => "<math><mtable><mtr{a}><mtd><mi>x</mi></mtd></mtr></mtable></math>".into(),
            "mtd" => "<math><mtable><mtr><mtd{a}><mi>x</mi></mtd></mtr></mtable></math>".into(),
            _ => format!("<math><{name}{{a}}><mi>x</mi></{name}></math>"),
        };
        out.push((name, html));
    }
    out
}

#[test]
fn every_allowed_element_is_kept_with_lang_dir_and_title() {
    let attrs = " lang=\"ja\" dir=\"rtl\" title=\"t\"";
    for (name, html) in contexts() {
        let out = clean(&html.replace("{a}", attrs));
        let open = format!("<{name} lang=\"ja\" dir=\"rtl\" title=\"t\">");
        assert!(out.contains(&open), "{name}: {out}");
        // Sanitizing is stable: the output sanitizes to itself.
        assert_eq!(clean(&out), out, "{name}");
    }
}

#[test]
fn class_id_style_and_handlers_go_from_every_element() {
    let bad = " class=\"c\" id=\"i\" style=\"font-size: 40px\" onclick=\"x()\" onmouseover=\"y()\" data-x=\"1\" tabindex=\"0\"";
    for (name, html) in contexts() {
        let out = clean(&html.replace("{a}", bad));
        assert!(out.contains(&format!("<{name}>")), "{name}: {out}");
        for gone in [
            "class",
            "id=",
            "style",
            "onclick",
            "onmouseover",
            "data-x",
            "tabindex",
        ] {
            assert!(!out.contains(gone), "{name} kept {gone}: {out}");
        }
    }
}

#[test]
fn each_attribute_only_where_allowed() {
    // (input, sanitized): kept on its element, dropped elsewhere.
    for (html, want) in [
        (
            "<a href=\"https://a.b/c\">x</a>",
            "<a href=\"https://a.b/c\">x</a>",
        ),
        ("<span href=\"https://a.b\">x</span>", "<span>x</span>"),
        (
            "<ol start=\"3\" reversed type=\"i\"><li value=\"5\">x</li></ol>",
            "<ol start=\"3\" type=\"i\" reversed><li value=\"5\">x</li></ol>",
        ),
        (
            "<ul start=\"3\" reversed type=\"i\" value=\"2\"><li type=\"a\">x</li></ul>",
            "<ul><li>x</li></ul>",
        ),
        (
            "<table><tbody><tr colspan=\"2\" scope=\"row\"><th colspan=\"2\" rowspan=\"2\" scope=\"row\">h</th><td colspan=\"3\" rowspan=\"1\" scope=\"col\">d</td></tr></tbody></table>",
            "<table><tbody><tr><th colspan=\"2\" rowspan=\"2\" scope=\"row\">h</th><td colspan=\"3\" rowspan=\"1\" scope=\"col\">d</td></tr></tbody></table>",
        ),
        (
            "<pre data-language=\"rust\"><code data-language=\"rust\">x</code></pre>",
            "<pre><code data-language=\"rust\">x</code></pre>",
        ),
        ("<span data-language=\"rust\">x</span>", "<span>x</span>"),
        (
            "<math display=\"block\"><mrow display=\"block\"><mi mathvariant=\"bold\">x</mi></mrow></math>",
            "<math display=\"block\"><mrow><mi mathvariant=\"bold\">x</mi></mrow></math>",
        ),
        (
            "<span mathvariant=\"bold\" display=\"block\">x</span>",
            "<span>x</span>",
        ),
        (
            "<span style=\"color: red\">a</span><mark style=\"background-color: blue\">b</mark>",
            "<span style=\"color: red\">a</span><mark style=\"background-color: blue\">b</mark>",
        ),
        (
            "<div style=\"color: red\">a</div><p style=\"color: red\">b</p><a style=\"color: red\">c</a><strong style=\"color: red\">d</strong>",
            "<div>a</div><p>b</p><a>c</a><strong>d</strong>",
        ),
    ] {
        assert_eq!(clean(html), want, "{html}");
    }
}

#[test]
fn data_cloze_only_on_span_in_cloze_text() {
    let html = "<span data-cloze=\"c1\">a</span><mark data-cloze=\"c2\">b</mark><b data-cloze=\"c3\">c</b>";
    assert_eq!(
        to_html(&parse(html, true)),
        "<span data-cloze=\"c1\">a</span><mark>b</mark><b>c</b>"
    );
    assert_eq!(clean(html), "<span>a</span><mark>b</mark><b>c</b>");
    // An ID with a control character is not an ID.
    // Whitespace around the value is part of it, so it is not an ID either.
    for id in [
        "c\u{1}", "c\u{7f}", "c\u{85}", "c\u{9f}", "c 1", "c:1", "", " c1", "c1 ", "c1\t",
        "\u{85}c1",
    ] {
        let html = format!("<span data-cloze=\"{id}\">x</span>");
        assert_eq!(to_html(&parse(&html, true)), "<span>x</span>", "{id:?}");
    }
}

#[test]
fn style_allows_only_the_seven_colors() {
    for name in ["red", "orange", "yellow", "green", "blue", "purple", "gray"] {
        assert_eq!(
            clean(&format!("<span style=\"color:{name}\">x</span>")),
            format!("<span style=\"color: {name}\">x</span>")
        );
        assert_eq!(
            clean(&format!(
                "<mark style=\"background-color: {name};\">x</mark>"
            )),
            format!("<mark style=\"background-color: {name}\">x</mark>")
        );
    }
    // Other names, notations, and properties go.
    for value in [
        "color: grey",
        "color: black",
        "color: white",
        "color: Red",
        "color: #ff0000",
        "color: rgb(255, 0, 0)",
        "color: red !important",
        "color: currentColor",
        "color: inherit",
        "background: red",
        "background-color: url(https://x.y/a.png)",
        "font-size: 40px",
        "color red",
        "",
    ] {
        assert_eq!(
            clean(&format!("<span style=\"{value}\">x</span>")),
            "<span>x</span>",
            "{value}"
        );
    }
    // Both properties at once, in either order; other declarations go.
    assert_eq!(
        clean("<mark style=\"font-size: 9px; background-color: green; color: purple\">x</mark>"),
        "<mark style=\"color: purple; background-color: green\">x</mark>"
    );
}

#[test]
fn links_must_be_absolute_http_https_or_mailto() {
    for ok in [
        "https://example.com",
        "http://example.com/a?b#c",
        "mailto:me@example.com",
        "HTTPS://EXAMPLE.COM",
    ] {
        assert_eq!(
            clean(&format!("<a href=\"{ok}\">x</a>")),
            format!("<a href=\"{ok}\">x</a>"),
            "{ok}"
        );
    }
    for bad in [
        "javascript:alert(1)",
        "JavaScript:alert(1)",
        "java&#x0A;script:alert(1)",
        "&#106;avascript:alert(1)",
        "vbscript:x",
        "data:text/html,<script>alert(1)</script>",
        "/relative",
        "relative/path",
        "#anchor",
        "?q=1",
        "//example.com",
        "ftp://example.com",
        "file:///etc/passwd",
        "https://",
        "https:example.com",
        "mailto:",
        "tel:123",
    ] {
        assert_eq!(
            clean(&format!("<a href=\"{bad}\">x</a>")),
            "<a>x</a>",
            "{bad}"
        );
    }
}

#[test]
fn everything_else_goes() {
    for (html, want) in [
        // Media elements are never HTML; they go with their content.
        ("a<img src=\"assets/x.png\" alt=\"x\">b", "ab"),
        ("a<audio src=\"x.mp3\">fallback</audio>b", "ab"),
        ("a<video src=\"x.mp4\"><track src=\"t\"></video>b", "ab"),
        ("a<picture><source srcset=\"x\"></picture>b", "ab"),
        // Comments, scripts, forms, frames, embedded objects.
        ("a<!-- c -->b", "ab"),
        ("a<script>alert(1)</script>b", "ab"),
        (
            "a<form action=\"https://x\"><input name=\"q\"><button>go</button></form>b",
            "ab",
        ),
        (
            "a<iframe src=\"https://x\"></iframe><frameset></frameset>b",
            "ab",
        ),
        ("a<object data=\"x\"></object><embed src=\"x\">b", "ab"),
        ("a<svg><circle r=\"1\"></circle><text>t</text></svg>b", "ab"),
        (
            "<link rel=\"stylesheet\" href=\"x\"><meta http-equiv=\"refresh\" content=\"0\">x",
            "x",
        ),
        // Elements outside the allowlist keep their text.
        (
            "<section><article>a</article></section><font color=\"red\">b</font>",
            "ab",
        ),
        ("<abbr title=\"t\">a</abbr><cite>b</cite><q>c</q>", "abc"),
        // Mutation XSS: what a browser would make of it is what is kept.
        (
            "<math><mtext><table><mglyph><style><img src=x onerror=alert(1)>",
            "<math><mtext></mtext></math>",
        ),
        (
            "<svg><style><img src=x onerror=alert(1)></style></svg>x",
            "x",
        ),
    ] {
        let out = clean(html);
        assert_eq!(out, want, "{html}");
        for gone in ["img", "onerror", "script", "style"] {
            assert!(!out.contains(gone), "{html}: {out}");
        }
    }
}

// ---- Robustness and properties ----------------------------------------------

use inza_html::{Element, MATHVARIANTS, MAX_DEPTH, Node, cloze_ids, parse_checked, policy};
use proptest::prelude::*;

/// Checks that a tree holds only the allowlist, with valid values, nested
/// at most `MAX_DEPTH` deep.
fn assert_allowlist(nodes: &[Node], cloze: bool, depth: usize, in_math: bool, in_cloze: bool) {
    for node in nodes {
        let Node::Element(el) = node else { continue };
        assert!(depth < MAX_DEPTH, "deeper than MAX_DEPTH");
        assert_element(el, cloze, in_math, in_cloze);
        let in_cloze = in_cloze || el.attrs.cloze.is_some();
        assert_allowlist(&el.children, cloze, depth + 1, el.math, in_cloze);
    }
}

fn assert_element(el: &Element, cloze: bool, in_math: bool, in_cloze: bool) {
    let a = &el.attrs;
    let html = !el.math;
    if el.math {
        assert!(MATHML_ELEMENTS.contains(&el.name), "{}", el.name);
        assert!(in_math || el.name == "math", "{} outside math", el.name);
    } else {
        assert!(HTML_ELEMENTS.contains(&el.name) && !in_math, "{}", el.name);
    }
    if let Some(lang) = &a.lang {
        assert!(policy::is_language_tag(lang), "{lang:?}");
    }
    if let Some(href) = &a.href {
        assert!(html && el.name == "a" && policy::is_link(href), "{href:?}");
    }
    let ol = html && el.name == "ol";
    assert!(ol || (a.start.is_none() && !a.reversed && a.list_type.is_none()));
    assert!((html && el.name == "li") || a.value.is_none());
    let cell = html && matches!(el.name, "th" | "td");
    assert!(cell || (a.colspan.is_none() && a.rowspan.is_none() && a.scope.is_none()));
    if let Some(l) = &a.code_language {
        assert!(html && el.name == "code" && policy::is_code_language(l));
    }
    assert!(!a.display_block || el.name == "math");
    assert!(
        a.mathvariant
            .is_none_or(|v| el.math && MATHVARIANTS.contains(&v))
    );
    if let Some(id) = &a.cloze {
        assert!(cloze && html && el.name == "span" && !in_cloze);
        assert!(policy::check_id(id).is_ok());
    }
    if a.color.is_some() || a.background.is_some() {
        assert!(
            html && matches!(el.name, "span" | "mark"),
            "style on {}",
            el.name
        );
    }
}

const PIECES: &[&str] = &[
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
    "<a href=\"javascript:x\">",
    "</a>",
    "<table>",
    "</table>",
    "<tr>",
    "<td colspan=\"2\">",
    "</td>",
    "<ul>",
    "<li value=\"3\">",
    "</ul>",
    "<ol start=\"2\" reversed>",
    "</ol>",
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
    "<mrow>",
    "</mrow>",
    "<mtext>",
    "<semantics>",
    "<annotation-xml encoding=\"text/html\">",
    "<svg>",
    "</svg>",
    "<template>",
    "<noscript>",
    "<script>",
    "</script>",
    "<style>",
    "<textarea>",
    "<xmp>",
    "<!--",
    "-->",
    "<![CDATA[",
    "]]>",
    "<!DOCTYPE html>",
    "&amp;",
    "&lt;",
    "&#13;",
    "&#0;",
    "&nbsp;",
    "\r\n",
    "\n",
    "\0",
    " ",
    "x",
    "私",
    "<span data-cloze=\"c1\" title=\"h\">",
    "<span data-cloze=\"c 2\">",
    "<span style=\"color: red; background-color: blue\">",
    "<mark style=\"color: grey\">",
    "<span lang=\"ja\" dir=\"rtl\" title=\"t\">",
    "<p class=\"c\" id=\"i\" onclick=\"x()\">",
    "<form>",
    "<select>",
    "<option>",
    "<frameset>",
    "<body>",
    "<h1>",
    "<br>",
    "</br>",
    "<hr>",
    "<img src=x>",
    "<font>",
    "<x>",
    "</x>",
    "<mglyph>",
    "<foreignObject>",
    "<nobr>",
];

fn html_ish() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            4 => prop::sample::select(PIECES).prop_map(str::to_string),
            1 => "[a-z<>/=\"' &;#\n]{0,8}",
        ],
        0..40,
    )
    .prop_map(|pieces| pieces.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// Sanitizing is idempotent, and the output holds only the allowlist.
    #[test]
    fn sanitized_html_is_stable_and_allowlist_only(html in html_ish(), cloze: bool) {
        let nodes = parse(&html, cloze);
        assert_allowlist(&nodes, cloze, 0, false, false);
        prop_assert!(cloze || cloze_ids(&nodes).is_empty());
        let out = to_html(&nodes);
        let again = parse(&out, cloze);
        prop_assert_eq!(&again, &nodes, "{:?} -> {:?}", html, out);
        prop_assert_eq!(to_html(&again), out);
    }
}

#[test]
fn deep_elements_outside_the_allowlist_do_not_overflow_the_stack() {
    // Each element outside the allowlist used to cost a stack frame without
    // counting towards MAX_DEPTH.
    for html in [
        "<x>".repeat(50_000),
        format!("<math>{}", "<semantics>".repeat(50_000)),
        format!(
            "{}<span data-cloze=\"c1\">a</span>",
            "<font>".repeat(50_000)
        ),
    ] {
        let parsed = parse_checked(&html, true);
        assert!(parsed.too_deep);
        assert_allowlist(&parsed.nodes, true, 0, false, false);
    }
    // Elements outside the allowlist count towards the depth.
    let html = format!("{}<b>deep</b>", "<font>".repeat(MAX_DEPTH));
    let parsed = parse_checked(&html, false);
    assert!(parsed.too_deep && parsed.nodes.is_empty());
}

#[test]
fn serialized_html_parses_back_to_the_same_tree() {
    for html in [
        // The parser drops one newline after `<pre>`.
        "<pre>\n\nx</pre>",
        "<pre>\n\n</pre>",
        "<pre><code>\nx</code></pre>",
        // A raw carriage return parses as a newline.
        "a&#13;b",
        "a&#13;&#10;b",
        "<pre>&#13;x</pre>",
        "<span title=\"a&#13;b\">x</span>",
        "<math><mtext>a&#13;b</mtext></math>",
    ] {
        for cloze in [false, true] {
            let nodes = parse(html, cloze);
            let out = to_html(&nodes);
            assert_eq!(parse(&out, cloze), nodes, "{html:?} -> {out:?}");
        }
    }
    assert_eq!(clean("<pre>\n\nx</pre>"), "<pre>\n\nx</pre>");
    assert_eq!(clean("a&#13;b"), "a&#13;b");
}

#[test]
fn removing_an_element_does_not_change_how_the_rest_parses() {
    // The parser nests `h6` in the unknown `ah.` inside `h5`; without
    // `ah.`, `<h6>` closes `h5`. The sanitized tree is the one the
    // serialized HTML parses to, as on web.
    let html =
        "<h5>Five<Ah.><h6 lang=\"fr\">Six</h6>loose text<blockquote><p>Q</p></blockquote><hr>";
    for cloze in [false, true] {
        let nodes = parse(html, cloze);
        assert_eq!(parse(&to_html(&nodes), cloze), nodes);
    }
    assert_eq!(
        clean(html),
        "<h5>Five</h5><h6 lang=\"fr\">Six</h6>loose text<blockquote><p>Q</p></blockquote><hr>"
    );
}

#[test]
fn trees_the_parser_builds_from_misnested_markup_are_stable() {
    // The adoption agency puts `a` inside `a` and `h4` inside `h4`, which
    // markup cannot express; the sanitized tree is the one its own HTML
    // parses to.
    for html in [
        "<h4>F</h4:<h5>x<a \u{1}(=ve</h5><h2 lang</h1>Q<h3>T</h><h4>F</h4:<h5>y<a (=ve</h5><h2 lang=\"",
        "<a>x<h3>t</h>y<a>z</a>",
        "<b><p>a<b>c</p>d</b>",
        "<a><table><a>x</table></a>",
    ] {
        for cloze in [false, true] {
            let nodes = parse(html, cloze);
            let out = to_html(&nodes);
            assert_eq!(parse(&out, cloze), nodes, "{html:?} -> {out:?}");
        }
    }
}

#[test]
fn deeply_nested_markup_is_parsed_in_linear_time() {
    // The parser takes time quadratic in the nesting depth: 30 000 nested
    // `div`s took seconds. It stops reading far past MAX_DEPTH.
    for html in [
        "<div>".repeat(30_000),
        "<rt>".repeat(30_000),
        format!("<table>{}", "<div>".repeat(30_000)),
        format!("<p>a</p>{}", "<blockquote><ul><li>".repeat(10_000)),
        // Found by fuzzing: each end tag scans the whole open-element stack.
        "x</span><annotation-xml encoding=\"text/html\">".repeat(15_000),
    ] {
        let start = std::time::Instant::now();
        let parsed = parse_checked(&html, false);
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        assert!(parsed.too_deep);
        assert_allowlist(&parsed.nodes, false, 0, false, false);
    }
    // Shallow content after deep content still counts as too deep.
    let html = format!("{}{}after", "<div>".repeat(300), "</div>".repeat(300));
    assert!(parse_checked(&html, false).too_deep);
}

#[test]
fn input_read_in_chunks_parses_as_one_piece() {
    // The parser reads 1024 bytes at a time; nothing splits at a boundary.
    for (tail, want) in [
        ("\r\nb", "\nb"),
        ("&amp;b", "&b"),
        ("&notin;b", "∉b"),
        ("私b", "私b"),
        ("<b>x</b>", "x"),
    ] {
        for pad in 1015..1025 {
            let html = format!("{}{tail}", "a".repeat(pad));
            let nodes = parse(&html, false);
            let text: String = nodes
                .iter()
                .map(|n| match n {
                    Node::Text(t) => t.clone(),
                    Node::Element(e) => match &e.children[..] {
                        [Node::Text(t)] => t.clone(),
                        _ => String::new(),
                    },
                })
                .collect();
            assert_eq!(text, format!("{}{want}", "a".repeat(pad)), "{pad} {tail:?}");
        }
    }
}
