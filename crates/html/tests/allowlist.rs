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
