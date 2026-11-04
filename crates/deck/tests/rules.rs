//! One invalid case and one valid near-miss for each validation rule
//! (DECK_DESIGN §11 "Validation").

use std::path::Path;

use inza_deck::*;

const DECK: &str = "format: open-deck\nid: test/deck\ntitle: Test\n";

fn assets() -> Files {
    static ASSETS: std::sync::OnceLock<Files> = std::sync::OnceLock::new();
    ASSETS
        .get_or_init(|| {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/assets");
            let mut files = Files::new();
            for e in std::fs::read_dir(dir).unwrap() {
                let e = e.unwrap();
                let name = e.file_name().into_string().unwrap();
                files.insert(format!("assets/{name}"), std::fs::read(e.path()).unwrap());
            }
            files
        })
        .clone()
}

fn package(deck: &str, notes: &str) -> Files {
    let mut files = assets();
    files.insert("deck.yaml".into(), deck.as_bytes().to_vec());
    files.insert("notes/a.yaml".into(), notes.as_bytes().to_vec());
    files
}

/// Checks a note file; returns every problem.
fn problems(notes: &str) -> Vec<Problem> {
    check_package(&package(DECK, notes)).problems
}

fn deck_problems(deck: &str) -> Vec<Problem> {
    check_package(&package(deck, "notes: []\n")).problems
}

/// Wraps note fields (YAML mapping body, 4-space indented) in a note file.
fn note(body: &str) -> String {
    let indented: Vec<String> = body.lines().map(|l| format!("    {l}")).collect();
    format!("notes:\n  - id: n1\n{}\n", indented.join("\n"))
}

fn pr(extra: &str) -> String {
    note(&format!("type: prompt_response\n{extra}"))
}

#[track_caller]
fn assert_ok(notes: &str) {
    let ps = problems(notes);
    assert!(
        ps.is_empty(),
        "expected valid:\n{notes}\n---\n{}",
        Report { problems: ps }
    );
}

/// Asserts exactly one problem with `code` and returns it.
#[track_caller]
fn assert_one(notes: &str, code: ErrorCode) -> Problem {
    let ps = problems(notes);
    let r = Report {
        problems: ps.clone(),
    };
    assert_eq!(ps.len(), 1, "expected only {code}:\n{notes}\n---\n{r}");
    assert_eq!(ps[0].code, code, "{notes}\n---\n{r}");
    ps[0].clone()
}

/// Asserts exactly one problem in `deck.yaml` with `code` at `field`.
#[track_caller]
fn assert_deck_one(deck: &str, code: ErrorCode, field: Option<&str>) -> Problem {
    let ps = deck_problems(deck);
    let r = Report {
        problems: ps.clone(),
    };
    assert_eq!(ps.len(), 1, "expected only {code}:\n{deck}\n---\n{r}");
    let p = ps[0].clone();
    assert_eq!(p.code, code, "{deck}\n---\n{r}");
    assert_eq!(p.file.as_deref(), Some("deck.yaml"), "{r}");
    assert_eq!(p.field.as_deref(), field, "{r}");
    p
}

#[track_caller]
fn assert_has(notes: &str, code: ErrorCode) -> Problem {
    let ps = problems(notes);
    let r = Report {
        problems: ps.clone(),
    };
    ps.into_iter()
        .find(|p| p.code == code)
        .unwrap_or_else(|| panic!("expected {code}:\n{notes}\n---\n{r}"))
}

// ---- YAML rules (§1) ------------------------------------------------------

#[test]
fn yaml_duplicate_key() {
    let p = assert_one(
        &pr("prompt: a\nanswer: b\nanswer: c"),
        ErrorCode::YamlDuplicateKey,
    );
    assert_eq!((p.line, p.column), (Some(6), Some(5)));
    assert_eq!(p.note_id.as_deref(), Some("n1"));
    assert_eq!(p.note_index, Some(0));
    assert_eq!(p.field.as_deref(), Some("answer"));
    assert_ok(&pr("prompt: a\nanswer: b\nhint: c"));
    // In the second note, inside a part.
    let p = assert_one(
        "notes:\n  - id: n1\n    type: prompt_response\n    prompt: a\n    answer: b\n  - id: n2\n    type: prompt_response\n    prompt: a\n    answer:\n      - html: b\n        html: c\n",
        ErrorCode::YamlDuplicateKey,
    );
    assert_eq!(p.note_id.as_deref(), Some("n2"));
    assert_eq!(p.note_index, Some(1));
    assert_eq!(p.field.as_deref(), Some("answer[0].html"));
}

#[test]
fn yaml_anchor_alias_merge_tag() {
    let ps = problems(&pr("prompt: &x a\nanswer: *x"));
    let codes: Vec<ErrorCode> = ps.iter().map(|p| p.code).collect();
    assert_eq!(codes, [ErrorCode::YamlAnchor, ErrorCode::YamlAlias]);
    let fields: Vec<_> = ps
        .iter()
        .map(|p| (p.note_index, p.field.as_deref()))
        .collect();
    assert_eq!(
        fields,
        [(Some(0), Some("prompt")), (Some(0), Some("answer"))]
    );
    assert_one(&pr("prompt: a\nanswer: !!str 19"), ErrorCode::YamlTag);
    assert_has(
        "notes:\n  - <<: {id: n1}\n    type: prompt_response\n    prompt: a\n    answer: b\n",
        ErrorCode::YamlMergeKey,
    );
    // Near misses: `&`, `*`, and `!` inside text.
    assert_ok(&pr(
        "prompt: a &amp; b\nanswer: \"*x and !y\"\ntyped: a & b",
    ));
}

#[test]
fn yaml_null_and_empty() {
    for v in ["null", "~", ""] {
        let p = assert_one(
            &pr(&format!("prompt: a\nanswer: b\nhint: {v}")),
            ErrorCode::FieldNull,
        );
        assert_eq!(p.field.as_deref(), Some("hint"));
    }
    // Optional lists too: omit them or write `[]`.
    for (field, v) in [("tags", "null"), ("media", "~")] {
        let p = assert_one(
            &pr(&format!("prompt: a\nanswer: b\n{field}: {v}")),
            ErrorCode::FieldNull,
        );
        assert_eq!(p.field.as_deref(), Some(field));
    }
    let p = assert_one(&pr("prompt: a\nanswer: \"\""), ErrorCode::FieldEmptyString);
    assert_eq!(p.field.as_deref(), Some("answer"));
    assert_one(&pr("prompt: a\nanswer: \"   \""), ErrorCode::FieldBlankText);
    // An empty list is valid where a list is optional.
    assert_ok(&pr("prompt: a\nanswer: b\nmedia: []\ntags: []"));
    // An empty note list is valid.
    assert_ok("notes: []\n");
}

#[test]
fn yaml_no_coercion() {
    let p = assert_one(&pr("prompt: Year?\nanswer: 19"), ErrorCode::FieldCoerced);
    assert_eq!(p.fix.as_deref(), Some("answer: \"19\""));
    assert_one(&pr("prompt: Is it?\nanswer: true"), ErrorCode::FieldCoerced);
    assert_one(&pr("prompt: a\nanswer: 1.5"), ErrorCode::FieldCoerced);
    let p = assert_one(
        &pr("prompt: a\nanswer: b\ntags: [n5, 2024]"),
        ErrorCode::FieldCoerced,
    );
    assert_eq!(p.field.as_deref(), Some("tags[1]"));
    assert_eq!(p.fix.as_deref(), Some("\"2024\""));
    // Near misses: quoted numbers, YAML 1.1 booleans (strings in 1.2), dates.
    assert_ok(&pr("prompt: \"19\"\nanswer: yes\nhint: 2024-01-01"));
    // Numbers are required for coordinates; quoted numbers are wrong there.
    let occ = note(
        "type: occlusion\nimage: {src: assets/still.png, alt: x}\nmasks:\n  - id: m\n    answer: a\n    shapes: [{kind: rect, x: \"1\", y: 1, w: 5, h: 5}]",
    );
    let p = assert_one(&occ, ErrorCode::FieldWrongType);
    assert_eq!(p.fix.as_deref(), Some("x: 1"));
}

#[test]
fn yaml_syntax_error_has_position() {
    let p = assert_one(
        "notes:\n  - {id: n1, type: prompt_response\n",
        ErrorCode::YamlSyntax,
    );
    assert!(p.line.is_some());
    assert_one(
        "notes: []\n---\nnotes: []\n",
        ErrorCode::YamlMultipleDocuments,
    );
    assert_one("", ErrorCode::YamlEmptyDocument);
    assert_one("# only a comment\n", ErrorCode::YamlEmptyDocument);
    // A key must be a plain field name, not a list or a mapping.
    let p = assert_one("notes: []\n? [a]\n: 1\n", ErrorCode::YamlComplexKey);
    assert_eq!(p.line, Some(2));
}

#[test]
fn unknown_fields_at_every_depth() {
    let p = assert_one(
        &pr("promt: a\nprompt: a\nanswer: b"),
        ErrorCode::FieldUnknown,
    );
    assert_eq!(p.fix.as_deref(), Some("prompt:"));
    assert_eq!(p.field.as_deref(), Some("promt"));
    let p = assert_one(
        &pr("prompt: a\nanswer:\n  - htm: b\n    html: c"),
        ErrorCode::FieldUnknown,
    );
    assert_eq!(p.field.as_deref(), Some("answer[0].htm"));
    let p = assert_one(
        &pr("prompt: a\nanswer: b\nmedia:\n  - {kind: audio, src: assets/a.mp3, autoplay: true}"),
        ErrorCode::FieldUnknown,
    );
    assert_eq!(p.field.as_deref(), Some("media[0].autoplay"));
    assert_one("deck: x\nnotes: []\n", ErrorCode::FieldUnknown);
    let occ = |extra_image: &str, extra_mask: &str, extra_shape: &str| {
        note(&format!(
            "type: occlusion\nimage: {{src: assets/still.png, alt: x{extra_image}}}\nmasks:\n  - id: m\n    answer: a{extra_mask}\n    shapes: [{{kind: rect, x: 1, y: 1, w: 5, h: 5{extra_shape}}}]"
        ))
    };
    assert_ok(&occ("", "", ""));
    assert_eq!(
        assert_one(&occ(", width: 100", "", ""), ErrorCode::FieldUnknown)
            .field
            .as_deref(),
        Some("image.width")
    );
    assert_one(&occ("", "\n    hint: h", ""), ErrorCode::FieldUnknown);
    assert_one(&occ("", "", ", r: 3"), ErrorCode::FieldUnknown);
    // A rect cannot have points; a polygon cannot have x.
    assert_one(&occ("", "", ", points: [[1, 1]]"), ErrorCode::FieldUnknown);
    assert_eq!(
        deck_problems(&format!("{DECK}author: me\n"))[0].code,
        ErrorCode::FieldUnknown
    );
    // A field of another note type is unknown too.
    let p = assert_one(
        &note("type: cloze\ntext: <span data-cloze=\"c1\">x</span>\nhint: h"),
        ErrorCode::FieldUnknown,
    );
    assert_eq!(p.field.as_deref(), Some("hint"));
}

#[test]
fn missing_required_fields() {
    let p = assert_one(
        "notes:\n  - {type: prompt_response, prompt: a, answer: b}\n",
        ErrorCode::FieldMissing,
    );
    assert_eq!(p.field.as_deref(), Some("id"));
    assert_eq!(
        assert_one(
            "notes:\n  - {id: n1, prompt: a, answer: b}\n",
            ErrorCode::FieldMissing
        )
        .field
        .as_deref(),
        Some("type")
    );
    assert_eq!(
        assert_one(&pr("prompt: a"), ErrorCode::FieldMissing)
            .field
            .as_deref(),
        Some("answer")
    );
    assert_eq!(
        assert_one(&note("type: cloze"), ErrorCode::FieldMissing)
            .field
            .as_deref(),
        Some("text")
    );
    assert_one(
        &pr("prompt: a\nanswer: b\nmedia: [{kind: audio}]"),
        ErrorCode::FieldMissing,
    );
    assert_one(
        &note("type: occlusion\nmasks: []\nimage: {src: assets/still.png}"),
        ErrorCode::FieldMissing,
    );
    assert_has("other: []\n", ErrorCode::FieldUnknown);
    assert_eq!(problems("{}\n")[0].code, ErrorCode::FieldMissing);
}

#[test]
fn wrong_types() {
    let p = assert_one(
        &pr("prompt: a\nanswer: b\ntags: jlpt"),
        ErrorCode::FieldWrongType,
    );
    assert_eq!(p.field.as_deref(), Some("tags"));
    assert_one(
        &pr("prompt: {html: a}\nanswer: b"),
        ErrorCode::FieldWrongType,
    );
    let p = assert_one(&pr("prompt:\n  - a\nanswer: b"), ErrorCode::FieldWrongType);
    assert_eq!(p.fix.as_deref(), Some("- html: a"));
    assert_one("notes: {}\n", ErrorCode::FieldWrongType);
    assert_one("notes:\n  - just text\n", ErrorCode::FieldWrongType);
    assert_one("- a\n", ErrorCode::FieldWrongType);
}

// ---- deck.yaml ------------------------------------------------------------

#[test]
fn manifest_rules() {
    assert!(deck_problems(DECK).is_empty());
    assert!(
        deck_problems(&format!(
            "{DECK}format_version: 1\ndescription: d\nlanguage: pt-BR\nlicense: MIT\n"
        ))
        .is_empty()
    );
    let p = assert_deck_one(
        "format: opendeck\nid: test/deck\ntitle: Test\n",
        ErrorCode::FormatUnknown,
        Some("format"),
    );
    assert_eq!(p.fix.as_deref(), Some("format: open-deck"));
    assert_deck_one(
        "id: test/deck\ntitle: Test\n",
        ErrorCode::FieldMissing,
        Some("format"),
    );
    let p = assert_deck_one(
        &format!("{DECK}format_version: 2\n"),
        ErrorCode::FormatVersionUnsupported,
        Some("format_version"),
    );
    // §2: the reader tells the learner to update the app.
    assert!(p.message.contains("Update the app"));
    assert_eq!(p.fix, None);
    // Below 1 is a mistake in the file, not a newer format.
    for v in ["0", "-1"] {
        let p = assert_deck_one(
            &format!("{DECK}format_version: {v}\n"),
            ErrorCode::FormatVersionUnsupported,
            Some("format_version"),
        );
        assert!(!p.message.contains("Update"), "{}", p.message);
        assert_eq!(p.fix.as_deref(), Some("format_version: 1"));
    }
    assert_deck_one(
        &format!("{DECK}format_version: \"1\"\n"),
        ErrorCode::FieldWrongType,
        Some("format_version"),
    );
    assert_deck_one(
        "format: open-deck\nid: test deck\ntitle: Test\n",
        ErrorCode::IdInvalid,
        Some("id"),
    );
    assert_deck_one(
        "format: open-deck\nid: test/deck\ntitle: \" \"\n",
        ErrorCode::FieldBlankText,
        Some("title"),
    );
    assert_deck_one(
        "format: open-deck\nid: test/deck\ntitle: 1984\n",
        ErrorCode::FieldCoerced,
        Some("title"),
    );
    let p = assert_deck_one(
        &format!("{DECK}language: english\n"),
        ErrorCode::LanguageInvalid,
        Some("language"),
    );
    assert_eq!(p.fix.as_deref(), Some("language: en"));
    assert_deck_one("", ErrorCode::YamlEmptyDocument, None);
}

// ---- IDs, tags, language ----------------------------------------------------

#[test]
fn note_ids() {
    for bad in ["\"a b\"", "\"a:b\"", "\"{a}\""] {
        let p = assert_one(
            &format!("notes:\n  - {{id: {bad}, type: prompt_response, prompt: a, answer: b}}\n"),
            ErrorCode::IdInvalid,
        );
        assert_eq!(p.field.as_deref(), Some("id"));
        assert!(p.fix.is_some());
    }
    assert_ok(
        "notes:\n  - {id: kaishi-0002-私, type: prompt_response, prompt: a, answer: b}\n  - {id: Kaishi-0002-私, type: prompt_response, prompt: a, answer: b}\n",
    );
}

#[test]
fn duplicate_note_ids_across_files() {
    let mut files = package(
        DECK,
        "notes:\n  - {id: x, type: prompt_response, prompt: a, answer: b}\n",
    );
    files.insert("notes/b.yaml".into(), b"notes:\n  - {id: y, type: prompt_response, prompt: a, answer: b}\n  - {id: x, type: prompt_response, prompt: a, answer: b}\n".to_vec());
    let r = check_package(&files);
    assert_eq!(r.problems.len(), 1, "{r}");
    let p = &r.problems[0];
    assert_eq!(p.code, ErrorCode::IdDuplicateNote);
    assert_eq!(p.file.as_deref(), Some("notes/b.yaml"));
    assert_eq!(p.note_id.as_deref(), Some("x"));
    assert_eq!(p.line, Some(3));
    assert!(p.message.contains("notes/a.yaml, line 2"), "{}", p.message);
    assert_eq!(p.fix.as_deref(), Some("id: x-2"));
}

#[test]
fn tags() {
    let p = assert_one(
        &pr("prompt: a\nanswer: b\ntags: [jlpt/]"),
        ErrorCode::TagEmptyLevel,
    );
    assert_eq!(p.fix.as_deref(), Some("jlpt"));
    assert_eq!(p.field.as_deref(), Some("tags[0]"));
    assert_one(
        &pr("prompt: a\nanswer: b\ntags: [/n5]"),
        ErrorCode::TagEmptyLevel,
    );
    assert_one(
        &pr("prompt: a\nanswer: b\ntags: [a//b]"),
        ErrorCode::TagEmptyLevel,
    );
    let p = assert_one(
        &pr("prompt: a\nanswer: b\ntags: [\"jlpt n5\"]"),
        ErrorCode::TagWhitespace,
    );
    assert_eq!(p.fix.as_deref(), Some("jlpt-n5"));
    let p = assert_one(
        &pr("prompt: a\nanswer: b\ntags: [a, b, a]"),
        ErrorCode::TagDuplicate,
    );
    assert_eq!(p.field.as_deref(), Some("tags[2]"));
    assert_eq!(p.fix.as_deref(), Some("tags: [a, b]"));
    assert_ok(&pr(
        "prompt: a\nanswer: b\ntags: [jlpt/n5, jlpt, JLPT, 日本語/文法]",
    ));
}

#[test]
fn languages() {
    let p = assert_one(
        &pr("language: en_US\nprompt: a\nanswer: b"),
        ErrorCode::LanguageInvalid,
    );
    assert_eq!(p.fix.as_deref(), Some("language: en-US"));
    let p = assert_one(
        &pr("prompt: [{html: a, language: Japanese}]\nanswer: b"),
        ErrorCode::LanguageInvalid,
    );
    assert_eq!(p.field.as_deref(), Some("prompt[0].language"));
    assert_eq!(p.fix.as_deref(), Some("language: ja"));
    assert_one(
        &pr("prompt: <span lang=\"jp jp\">a</span>\nanswer: b"),
        ErrorCode::LanguageInvalid,
    );
    assert_ok(&pr(
        "language: ja\nprompt: [{html: a, language: zh-Hant-TW}]\nanswer: <span lang=\"pt-BR\">b</span>",
    ));
}

// ---- Enums ----------------------------------------------------------------

#[test]
fn unsupported_values() {
    let p = assert_one(
        "notes:\n  - {id: n1, type: basic, prompt: a, answer: b}\n",
        ErrorCode::NoteTypeUnknown,
    );
    assert_eq!(p.fix.as_deref(), Some("type: prompt_response"));
    let p = assert_one(
        "notes:\n  - {id: n1, type: clozed, text: x}\n",
        ErrorCode::NoteTypeUnknown,
    );
    assert_eq!(p.fix.as_deref(), Some("type: cloze"));
    let p = assert_one(
        &pr("prompt: a\nanswer: b\nmedia: [{kind: picture, src: assets/still.png, alt: x}]"),
        ErrorCode::MediaKindUnknown,
    );
    assert_eq!(p.field.as_deref(), Some("media[0].kind"));
    assert_one(
        &pr("prompt: a\nanswer: b\nmedia: [{kind: audio, src: assets/a.mp3, side: rear}]"),
        ErrorCode::MediaSideUnknown,
    );
    let occ = |hide: &str, kind: &str| {
        note(&format!(
            "type: occlusion\n{hide}image: {{src: assets/still.png, alt: x}}\nmasks:\n  - id: m\n    answer: a\n    shapes: [{{kind: {kind}, x: 1, y: 1, w: 5, h: 5}}]"
        ))
    };
    assert_one(&occ("hide: some\n", "rect"), ErrorCode::HideUnknown);
    let p = assert_one(&occ("", "circle"), ErrorCode::ShapeKindUnknown);
    assert_eq!(p.field.as_deref(), Some("masks[0].shapes[0].kind"));
    assert_eq!(p.fix.as_deref(), Some("kind: ellipse"));
    let p = assert_one(&occ("", "rectangle"), ErrorCode::ShapeKindUnknown);
    assert_eq!(p.fix.as_deref(), Some("kind: rect"));
    assert_ok(&occ("hide: one\n", "ellipse"));
    assert_ok(&occ("hide: all\n", "rect"));
}

// ---- Safe HTML (§6) -------------------------------------------------------

#[track_caller]
fn html_code(html: &str, code: ErrorCode) -> Problem {
    assert_one(&pr(&format!("prompt: a\nanswer: |\n  {html}")), code)
}

#[track_caller]
fn html_ok(html: &str) {
    assert_ok(&pr(&format!("prompt: a\nanswer: |\n  {html}")));
}

#[test]
fn html_elements() {
    let p = html_code(
        "<font color=\"#f00\">x</font>",
        ErrorCode::HtmlElementNotAllowed,
    );
    assert_eq!(
        p.fix.as_deref(),
        Some("<span style=\"color: red\">…</span>")
    );
    // Without a color, the fix has none either.
    let p = html_code("<font size=2>x</font>", ErrorCode::HtmlElementNotAllowed);
    assert_eq!(p.fix.as_deref(), Some("<span>…</span>"));
    html_code(
        "<script>alert(1)</script>",
        ErrorCode::HtmlElementNotAllowed,
    );
    html_code("<style>p{}</style>", ErrorCode::HtmlElementNotAllowed);
    html_code(
        "<iframe src=\"https://x\"></iframe>",
        ErrorCode::HtmlElementNotAllowed,
    );
    html_code("<form>x</form>", ErrorCode::HtmlElementNotAllowed);
    // Frames, forms, and inert or fallback content (§6).
    for bad in [
        "<frameset></frameset>",
        "<input>",
        "<template>x</template>",
        "<noscript>x</noscript>",
    ] {
        html_code(bad, ErrorCode::HtmlElementNotAllowed);
    }
    let p = html_code("<section>x</section>", ErrorCode::HtmlElementNotAllowed);
    assert_eq!(p.fix.as_deref(), Some("<div>…</div>"));
    html_code("<body>x</body>", ErrorCode::HtmlDocument);
    html_code("<!DOCTYPE html>x", ErrorCode::HtmlDocument);
    html_ok("<p>a</p><hr><h1>b</h1><div><blockquote>c</blockquote></div><pre><code>d</code></pre>");
    html_ok(
        "<strong>a</strong><b>b</b><em>c</em><i>d</i><u>e</u><s>f</s><ins>g</ins><del>h</del><mark>i</mark><small>j</small>x<sub>2</sub>y<sup>3</sup><kbd>k</kbd><samp>l</samp><var>m</var><br>",
    );
    html_ok("<ul><li>a<li>b</ul><ol><li>c</li></ol><dl><dt>d<dd>e</dl>");
    html_ok("<table><caption>c</caption><thead><tr><th>a<th>b<tbody><tr><td>1<td>2</table>");
    html_ok("<ruby>私<rp>(</rp><rt>わたし</rt><rp>)</rp></ruby>");
    html_ok("<P>Upper case tags are HTML too</P>");
}

#[test]
fn html_media_elements_are_media() {
    let p = html_code(
        "<img src=\"assets/images/knee.webp\" alt=\"Knee\">",
        ErrorCode::HtmlMediaElement,
    );
    assert_eq!(
        p.fix.as_deref(),
        Some("media:\n  - kind: image\n    src: assets/images/knee.webp\n    alt: Knee")
    );
    let p = html_code(
        "<audio src=\"word.mp3\"></audio>",
        ErrorCode::HtmlMediaElement,
    );
    assert_eq!(
        p.fix.as_deref(),
        Some("media:\n  - kind: audio\n    src: assets/audio/word.mp3")
    );
    html_code("<video src=\"v.mp4\"></video>", ErrorCode::HtmlMediaElement);
    // A <source> inside it is part of the same problem.
    let p = html_code(
        "<audio><source src=\"a.mp3\"></audio>",
        ErrorCode::HtmlMediaElement,
    );
    assert!(p.fix.unwrap().contains("kind: audio"));
    // Embedded objects (§6) are media too (§7: SVG is always an image).
    html_code("<object data=x>", ErrorCode::HtmlMediaElement);
    html_code("<embed src=x>", ErrorCode::HtmlMediaElement);
    let ps = problems(&pr("prompt: a\nanswer: |\n  <svg><circle r=\"1\"/></svg>"));
    assert_eq!(ps[0].code, ErrorCode::HtmlMediaElement, "{ps:?}");
    assert!(
        ps.iter().all(|p| p.field.as_deref() == Some("answer")),
        "{ps:?}"
    );
}

#[test]
fn html_attributes() {
    let p = html_code("<span class=\"hl\">x</span>", ErrorCode::HtmlClassAttribute);
    assert_eq!(p.fix.as_deref(), Some("<span>"));
    assert_eq!(p.field.as_deref(), Some("answer"));
    let p = html_code(
        "<p id=\"a\" lang=\"en\">x</p>",
        ErrorCode::HtmlAttributeNotAllowed,
    );
    assert_eq!(p.fix.as_deref(), Some("<p lang=\"en\">"));
    html_code(
        "<span onclick=\"x()\">x</span>",
        ErrorCode::HtmlAttributeNotAllowed,
    );
    html_code(
        "<p href=\"https://a.b\">x</p>",
        ErrorCode::HtmlAttributeNotAllowed,
    );
    html_code("<p start=\"1\">x</p>", ErrorCode::HtmlAttributeNotAllowed);
    html_code(
        "<pre data-language=\"rust\">x</pre>",
        ErrorCode::HtmlAttributeNotAllowed,
    );
    html_code(
        "<span title=\"a\" title=\"b\">x</span>",
        ErrorCode::HtmlDuplicateAttribute,
    );
    html_code("<td colspan=\"x\">1</td>", ErrorCode::HtmlAttributeValue);
    html_code(
        "<ol type=\"square\"><li>x</ol>",
        ErrorCode::HtmlAttributeValue,
    );
    html_code("<p dir=\"up\">x</p>", ErrorCode::HtmlAttributeValue);
    // Ranges: colspan 1–1000, rowspan 0–65534, integers only.
    for bad in [
        "<td colspan=\"0\">1</td>",
        "<td rowspan=\"70000\">1</td>",
        "<th scope=\"all\">1</th>",
        "<li value=\"1.5\">x</li>",
        "<ol start=\"x\"><li>y</ol>",
    ] {
        html_code(bad, ErrorCode::HtmlAttributeValue);
    }
    html_ok(
        "<p lang=\"ja\" dir=\"ltr\" title=\"t\">x</p><ol start=\"3\" reversed type=\"a\"><li value=\"7\">x</ol>",
    );
    html_ok("<table><tr><th scope=\"col\" colspan=\"2\" rowspan=\"1\">x</th></tr></table>");
    html_ok("<pre><code data-language=\"rust\">fn main() {}</code></pre>");
}

#[test]
fn html_style_color() {
    let p = html_code(
        "<span style=\"color: #ff0000\">x</span>",
        ErrorCode::HtmlStyleColor,
    );
    assert_eq!(p.fix.as_deref(), Some("<span style=\"color: red\">"));
    let p = html_code(
        "<span style=\"color: grey\">x</span>",
        ErrorCode::HtmlStyleColor,
    );
    assert_eq!(p.fix.as_deref(), Some("<span style=\"color: gray\">"));
    let p = html_code(
        "<span style=\"font-weight: bold\">x</span>",
        ErrorCode::HtmlStyleProperty,
    );
    assert_eq!(p.fix.as_deref(), Some("<strong>…</strong>"));
    html_code(
        "<span style=\"color: red; color: blue\">x</span>",
        ErrorCode::HtmlStyleDuplicate,
    );
    html_code(
        "<mark style=\"background-color: red; background-color: blue\">x</mark>",
        ErrorCode::HtmlStyleDuplicate,
    );
    let p = html_code(
        "<p style=\"color: red\">x</p>",
        ErrorCode::HtmlStyleNotAllowed,
    );
    assert_eq!(
        p.fix.as_deref(),
        Some("<p><span style=\"color: red\">…</span>")
    );
    html_code(
        "<span style=\"color red\">x</span>",
        ErrorCode::HtmlStyleSyntax,
    );
    html_code("<span style=\"\">x</span>", ErrorCode::HtmlStyleSyntax);
    html_code(
        "<span style=\"color: Red\">x</span>",
        ErrorCode::HtmlStyleColor,
    );
    html_code(
        "<span style=\"color: red !important\">x</span>",
        ErrorCode::HtmlStyleColor,
    );
    html_ok(
        "<span style=\"color: blue\">der</span> <mark style=\"background-color: yellow; color: purple;\">x</mark>",
    );
    for c in inza_html::ColorName::ALL.map(inza_html::ColorName::as_str) {
        html_ok(&format!("<span style=\"color:{c}\">x</span>"));
    }
}

#[test]
fn html_links() {
    let p = html_code(
        "<a href=\"javascript:alert(1)\">x</a>",
        ErrorCode::HtmlLinkScheme,
    );
    assert_eq!(p.field.as_deref(), Some("answer"));
    html_code("<a href=\"/relative\">x</a>", ErrorCode::HtmlLinkScheme);
    // Obfuscated schemes: references are decoded and case is ignored, and
    // a URL needs a host or an address.
    for bad in [
        "java&#x0A;script:x",
        "&#106;avascript:x",
        "JavaScript:x",
        "//a.b",
        "https://",
        "mailto:",
    ] {
        html_code(
            &format!("<a href=\"{bad}\">x</a>"),
            ErrorCode::HtmlLinkScheme,
        );
    }
    html_code("<a href=\"ftp://a.b\">x</a>", ErrorCode::HtmlLinkScheme);
    html_code(
        "<a href=\"data:text/html,x\">x</a>",
        ErrorCode::HtmlLinkScheme,
    );
    let p = html_code(
        "<a href=\"www.rust-lang.org\">x</a>",
        ErrorCode::HtmlLinkScheme,
    );
    assert_eq!(
        p.fix.as_deref(),
        Some("<a href=\"https://www.rust-lang.org\">")
    );
    html_ok(
        "<a href=\"https://www.rust-lang.org/learn\">a</a> <a href=\"http://a.b\">b</a> <a href=\"mailto:me@a.b\">c</a> <a href=\"HTTPS://A.B\">d</a>",
    );
}

#[test]
fn html_syntax() {
    let p = html_code("1 < 2", ErrorCode::HtmlUnescapedLt);
    assert_eq!(p.fix.as_deref(), Some("1 &lt; 2"));
    let p = html_code("salt & pepper", ErrorCode::HtmlUnescapedAmp);
    assert_eq!(p.fix.as_deref(), Some("salt &amp; pepper"));
    html_code("&nbsp without semicolon", ErrorCode::HtmlUnescapedAmp);
    html_code("&bogus;", ErrorCode::HtmlUnescapedAmp);
    html_code("a <!-- note --> b", ErrorCode::HtmlComment);
    let p = html_code("<b>bold", ErrorCode::HtmlUnclosedElement);
    assert_eq!(p.fix.as_deref(), Some("<b>bold</b>"));
    html_code("bold</b>", ErrorCode::HtmlUnexpectedEndTag);
    html_code("<b><i>x</b></i>", ErrorCode::HtmlUnclosedElement);
    html_code("<span/>", ErrorCode::HtmlSelfClosing);
    html_code("a</br>", ErrorCode::HtmlUnexpectedEndTag);
    html_code("<p title=>x</p>", ErrorCode::HtmlSyntax);
    html_code("<p title=\"x>y</p>", ErrorCode::HtmlSyntax);
    html_code("<p title=a\"b>y</p>", ErrorCode::HtmlSyntax);
    html_ok("1 &lt; 2 &amp;&amp; 3 &gt; 2 &nbsp; &#x41; &#65; &eacute; <br/> <br />");
}

#[test]
fn html_must_parse_as_written() {
    // Optional end tags and implied row groups build the tree as written.
    html_ok("<p>a<p>b <ul><li>c<li>d</ul> <table><tr><td>e<td>f</table>");
    // A browser closes `span` and `p` at `div`.
    html_code(
        "<p><span>a<div>b</div></span></p>",
        ErrorCode::HtmlParsesDifferently,
    );
    // A browser drops table parts outside `table`, and moves text out of it.
    html_code("<td>x</td>", ErrorCode::HtmlParsesDifferently);
    html_code("<table>x</table>", ErrorCode::HtmlParsesDifferently);
    let deep = format!("{}x{}", "<b>".repeat(70), "</b>".repeat(70));
    html_code(&deep, ErrorCode::HtmlTooDeep);
    html_ok(&format!("{}x{}", "<b>".repeat(60), "</b>".repeat(60)));
    // The answer a browser would hide is not the one written.
    assert_one(
        &cloze("<p><span data-cloze=\"c1\">x<div>y</div></span></p>"),
        ErrorCode::HtmlParsesDifferently,
    );
}

#[test]
fn mathml() {
    html_ok(
        "<math display=\"block\"><mfrac><mi>a</mi><mn>2</mn></mfrac><msqrt><mi mathvariant=\"bold\">x</mi></msqrt><mspace/></math>",
    );
    html_ok(
        "<math><msubsup><mo>∫</mo><mn>0</mn><mn>1</mn></msubsup><mtable><mtr><mtd><mtext>t</mtext></mtd></mtr></mtable></math>",
    );
    let p = html_code("<mi>x</mi>", ErrorCode::HtmlMathmlOutsideMath);
    assert_eq!(p.fix.as_deref(), Some("<math><mi>x</mi></math>"));
    // The fix wraps the whole element, to its matching end tag.
    let ps = problems(&pr(
        "prompt: a\nanswer: |\n  <mrow><mrow><mi>a</mi></mrow><mn>1</mn></mrow>",
    ));
    assert_eq!(
        ps[0].fix.as_deref(),
        Some("<math><mrow><mrow><mi>a</mi></mrow><mn>1</mn></mrow></math>")
    );
    html_code("<math><p>x</p></math>", ErrorCode::HtmlHtmlInsideMath);
    html_code(
        "<math><semantics><mi>x</mi></semantics></math>",
        ErrorCode::HtmlElementNotAllowed,
    );
    html_code(
        "<math display=\"wide\"><mi>x</mi></math>",
        ErrorCode::HtmlAttributeValue,
    );
    html_code(
        "<math><mi mathvariant=\"comic\">x</mi></math>",
        ErrorCode::HtmlAttributeValue,
    );
    html_code(
        "<p mathvariant=\"bold\">x</p>",
        ErrorCode::HtmlAttributeNotAllowed,
    );
}

#[test]
fn html_problem_positions_in_block_scalars() {
    let notes = pr("prompt: |\n  <p>Line one</p>\n  <p class=\"x\">Line two</p>\nanswer: b");
    let p = assert_one(&notes, ErrorCode::HtmlClassAttribute);
    // Line 6 of the file, column of `class` (8 spaces of YAML + `<p `).
    assert_eq!((p.line, p.column), (Some(6), Some(10)));
    assert_eq!(p.field.as_deref(), Some("prompt"));
    assert_eq!(p.note_id.as_deref(), Some("n1"));
    assert_eq!(p.file.as_deref(), Some("notes/a.yaml"));
    // Single-line quoted string.
    let p = assert_one(
        &pr("prompt: 'x <b class=\"y\">z</b>'\nanswer: b"),
        ErrorCode::HtmlClassAttribute,
    );
    assert_eq!((p.line, p.column), (Some(4), Some(19)));
    // A part.
    let p = assert_one(
        &pr("prompt: a\nanswer:\n  - html: ok\n  - html: <img src=\"x\">"),
        ErrorCode::HtmlMediaElement,
    );
    assert_eq!(p.field.as_deref(), Some("answer[1].html"));
}

// ---- Cloze (§8) -----------------------------------------------------------

fn cloze(text: &str) -> String {
    note(&format!("type: cloze\ntext: '{text}'"))
}

#[test]
fn cloze_rules() {
    assert_ok(&cloze(
        "A <span data-cloze=\"c1\" title=\"hint\">b</span> <span data-cloze=\"c2\"><ruby>私<rt>わたし</rt></ruby></span> <span data-cloze=\"c1\">c</span>",
    ));
    let p = assert_one(&cloze("No clozes here."), ErrorCode::ClozeMissing);
    assert!(p.fix.unwrap().contains("data-cloze=\"c1\""));
    assert_one(
        &cloze("<b data-cloze=\"c1\">x</b>"),
        ErrorCode::ClozeNotSpan,
    );
    assert_one(
        &cloze("<span data-cloze=\"c1\">a <span data-cloze=\"c2\">b</span></span>"),
        ErrorCode::ClozeNested,
    );
    // A non-cloze span inside a cloze is fine.
    assert_ok(&cloze(
        "<span data-cloze=\"c1\">a <span style=\"color: red\">b</span></span>",
    ));
    assert_one(
        &cloze("<span data-cloze=\"c1\"> </span>"),
        ErrorCode::ClozeEmptyAnswer,
    );
    assert_one(
        &cloze("<span data-cloze=\"c1\"><rt></rt></span>"),
        ErrorCode::ClozeEmptyAnswer,
    );
    let p = assert_one(
        &cloze("<span data-cloze=\"c1\" title=\" \">x</span>"),
        ErrorCode::ClozeEmptyHint,
    );
    assert_eq!(p.fix.as_deref(), Some("<span data-cloze=\"c1\">"));
    let p = assert_one(
        &cloze("<span data-cloze=\"c 1\">x</span>"),
        ErrorCode::ClozeInvalidId,
    );
    assert_eq!(p.fix.as_deref(), Some("data-cloze=\"c-1\""));
    assert_one(
        &cloze("<span data-cloze=\"\">x</span>"),
        ErrorCode::ClozeInvalidId,
    );
    // A cloze cannot span two parts.
    let two = note("type: cloze\ntext:\n  - html: <span data-cloze=\"c1\">a\n  - html: b</span>");
    let codes: Vec<ErrorCode> = problems(&two).iter().map(|p| p.code).collect();
    assert!(codes.contains(&ErrorCode::HtmlUnclosedElement), "{codes:?}");
    // data-cloze outside a cloze text.
    let p = assert_one(
        &pr("prompt: <span data-cloze=\"c1\">x</span>\nanswer: b"),
        ErrorCode::ClozeOutsideText,
    );
    assert_eq!(p.fix.as_deref(), Some("<span>"));
    assert_one(
        &note(
            "type: cloze\ntext: <span data-cloze=\"c1\">x</span>\nextra: <span data-cloze=\"c2\">y</span>",
        ),
        ErrorCode::ClozeOutsideText,
    );
    // typed
    assert_ok(&note(
        "type: cloze\ntyped: true\ntext: <span data-cloze=\"c1\">x</span>",
    ));
    assert_one(
        &note("type: cloze\ntyped: false\ntext: <span data-cloze=\"c1\">x</span>"),
        ErrorCode::FieldInvalidValue,
    );
    let p = assert_one(
        &note("type: cloze\ntyped: \"true\"\ntext: <span data-cloze=\"c1\">x</span>"),
        ErrorCode::FieldWrongType,
    );
    assert_eq!(p.fix.as_deref(), Some("typed: true"));
    assert_one(
        &pr("prompt: a\nanswer: b\ntyped: true"),
        ErrorCode::FieldWrongType,
    );
    assert_ok(&pr("prompt: a\nanswer: b\ntyped: b"));
}

// ---- Content, sides, and media (§4, §7) ------------------------------------

#[test]
fn parts() {
    let p = assert_one(
        &pr("prompt: a\nanswer:\n  - label: Meaning"),
        ErrorCode::PartEmpty,
    );
    assert_eq!(p.field.as_deref(), Some("answer[0]"));
    assert_one(
        &pr("prompt: a\nanswer:\n  - {media: []}"),
        ErrorCode::PartEmpty,
    );
    assert_one(&pr("prompt: a\nanswer: []"), ErrorCode::FieldEmptyList);
    assert_ok(&pr(
        "prompt: a\nanswer:\n  - media: [{kind: audio, src: assets/a.mp3}]\n  - label: L\n    html: x",
    ));
    assert_one(
        &pr("prompt: a\nanswer:\n  - {html: x, label: \" \"}"),
        ErrorCode::FieldBlankText,
    );
}

#[test]
fn front_must_show_something() {
    let back_only = "[{media: [{kind: audio, src: assets/a.mp3, side: back}]}]";
    let p = assert_one(
        &pr(&format!("prompt: {back_only}\nanswer: b")),
        ErrorCode::ContentNothingOnFront,
    );
    assert_eq!(p.field.as_deref(), Some("prompt"));
    assert!(p.fix.is_some());
    // A blank prompt without media is only blank text.
    assert_one(&pr("prompt: ' '\nanswer: b"), ErrorCode::FieldBlankText);
    assert_one(
        &pr(&format!("prompt: a\nanswer: b\nreverse: {back_only}")),
        ErrorCode::ContentNothingOnFront,
    );
    // Near misses: html with back media; media visible on the front.
    assert_ok(&pr(
        "prompt: [{html: 私, media: [{kind: audio, src: assets/a.mp3, side: back}]}]\nanswer: b",
    ));
    assert_ok(&pr(
        "prompt: [{media: [{kind: audio, src: assets/a.mp3, side: front}]}]\nanswer: b",
    ));
    assert_ok(&pr(
        "prompt: [{media: [{kind: audio, src: assets/a.mp3}]}]\nanswer: b\nreverse: [{media: [{kind: image, src: assets/still.png, alt: x}]}]",
    ));
}

#[test]
fn media_side_visibility() {
    let m = |side: &str| {
        format!("[{{html: x, media: [{{kind: audio, src: assets/a.mp3, side: {side}}}]}}]")
    };
    // Back-only fields cannot hold side: front.
    let p = assert_one(
        &pr(&format!("prompt: a\nanswer: {}", m("front"))),
        ErrorCode::MediaSideNeverVisible,
    );
    assert_eq!(p.field.as_deref(), Some("answer[0].media[0].side"));
    assert_eq!(p.fix.as_deref(), Some("side: back"));
    assert_ok(&pr(&format!("prompt: a\nanswer: {}", m("back"))));
    assert_one(
        &note(&format!(
            "type: cloze\ntext: <span data-cloze=\"c1\">x</span>\nextra: {}",
            m("front")
        )),
        ErrorCode::MediaSideNeverVisible,
    );
    assert_one(
        &pr(&format!("prompt: a\nanswer: b\npersonal: {}", m("front"))),
        ErrorCode::MediaSideNeverVisible,
    );
    // The hint shows only on the front.
    assert_one(
        &pr(&format!("prompt: a\nanswer: b\nhint: {}", m("back"))),
        ErrorCode::MediaSideNeverVisible,
    );
    assert_ok(&pr(&format!("prompt: a\nanswer: b\nhint: {}", m("front"))));
    // Fields shown on both sides allow every side; so does note-level media.
    for side in ["front", "back", "both"] {
        assert_ok(&pr(&format!(
            "prompt: {}\nanswer: b\nreverse: {}\nmedia: [{{kind: audio, src: assets/a.mp3, side: {side}}}]",
            m(side),
            m(side)
        )));
    }
    // Mask answers are back-only.
    let occ = |side: &str| {
        note(&format!(
            "type: occlusion\nimage: {{src: assets/still.png, alt: x}}\nmasks:\n  - id: m\n    answer: {}\n    shapes: [{{kind: rect, x: 1, y: 1, w: 5, h: 5}}]",
            m(side)
        ))
    };
    assert_one(&occ("front"), ErrorCode::MediaSideNeverVisible);
    assert_ok(&occ("back"));
}

#[test]
fn media_fields() {
    let p = assert_one(
        &pr("prompt: a\nanswer: b\nmedia: [{kind: image, src: assets/still.png}]"),
        ErrorCode::MediaAltMissing,
    );
    assert_eq!(p.field.as_deref(), Some("media[0].alt"));
    let p = assert_one(
        &pr("prompt: a\nanswer: b\nmedia: [{kind: audio, src: assets/a.mp3, alt: Word}]"),
        ErrorCode::MediaAltNotImage,
    );
    assert_eq!(p.fix.as_deref(), Some("label: Word"));
    let p = assert_one(
        &pr(
            "prompt: a\nanswer: b\nmedia: [{kind: image, src: assets/still.png, alt: x, label: L}]",
        ),
        ErrorCode::MediaLabelOnImage,
    );
    assert_eq!(p.fix.as_deref(), Some("alt: L"));
    assert_ok(&pr(
        "prompt: a\nanswer: b\nmedia: [{kind: image, src: assets/still.png, alt: x}, {kind: video, src: assets/a.mp3, label: V}, {kind: image, src: assets/still.png, alt: same file twice}]",
    ));
    // Animated images and SVG are fine as ordinary media (§7), also an SVG
    // without pixel dimensions.
    for src in [
        "assets/anim.gif",
        "assets/anim.webp",
        "assets/anim.png",
        "assets/sized.svg",
        "assets/unsized.svg",
    ] {
        assert_ok(&pr(&format!(
            "prompt: [{{html: a, media: [{{kind: image, src: {src}, alt: x}}]}}]\nanswer: b\nmedia: [{{kind: image, src: {src}, alt: x}}]"
        )));
    }
}

#[test]
fn asset_paths() {
    let m = |src: &str| {
        pr(&format!(
            "prompt: a\nanswer: b\nmedia: [{{kind: audio, src: '{src}'}}]"
        ))
    };
    let p = assert_one(&m("https://example.com/a.mp3"), ErrorCode::AssetPathInvalid);
    assert_eq!(p.field.as_deref(), Some("media[0].src"));
    assert_eq!(p.fix.as_deref(), Some("src: assets/a.mp3"));
    assert_one(
        &m("data:audio/mp3;base64,AAAA"),
        ErrorCode::AssetPathInvalid,
    );
    assert_one(&m("audio/a.mp3"), ErrorCode::AssetPathInvalid);
    assert_one(&m("./assets/a.mp3"), ErrorCode::AssetPathInvalid);
    assert_one(&m("assets/../assets/a.mp3"), ErrorCode::AssetPathInvalid);
    let p = assert_one(&m("assets\\a.mp3"), ErrorCode::AssetPathInvalid);
    assert_eq!(p.fix.as_deref(), Some("src: assets/a.mp3"));
    assert_one(&m("assets//a.mp3"), ErrorCode::AssetPathInvalid);
    let p = assert_one(&m("assets/missing.mp3"), ErrorCode::AssetMissing);
    assert_eq!(p.field.as_deref(), Some("media[0].src"));
    // The fix keeps the folders of the path.
    for (src, fix) in [
        ("./assets/a.mp3", "assets/a.mp3"),
        ("/assets/a.mp3", "assets/a.mp3"),
        ("Assets/audio/a.mp3", "assets/audio/a.mp3"),
        ("audio/a.mp3", "assets/audio/a.mp3"),
        ("audio\\a.mp3", "assets/audio/a.mp3"),
    ] {
        let p = assert_one(&m(src), ErrorCode::AssetPathInvalid);
        assert_eq!(
            p.fix.as_deref(),
            Some(format!("src: {fix}").as_str()),
            "{src}"
        );
    }
    let p = assert_one(&m("assets/A.mp3"), ErrorCode::AssetMissing);
    assert_eq!(p.fix.as_deref(), Some("src: assets/a.mp3"));
    assert_ok(&m("assets/a.mp3"));
}

// ---- Occlusion (§8) -------------------------------------------------------

fn occlusion(image: &str, shapes: &str) -> String {
    note(&format!(
        "type: occlusion\nimage: {{src: {image}, alt: Diagram}}\nmasks:\n  - id: m1\n    answer: A\n    shapes: [{shapes}]"
    ))
}

const RECT: &str = "{kind: rect, x: 10, y: 10, w: 20, h: 20}";

#[test]
fn occlusion_images() {
    for still in [
        "assets/still.png",
        "assets/still.jpg",
        "assets/still.webp",
        "assets/still.gif",
        "assets/sized.svg",
    ] {
        assert_ok(&occlusion(still, RECT));
        // Every fixture is 100×80: width and height are not swapped.
        assert_ok(&occlusion(still, "{kind: rect, x: 95, y: 0, w: 5, h: 5}"));
        let p = assert_one(
            &occlusion(still, "{kind: rect, x: 0, y: 80, w: 5, h: 5}"),
            ErrorCode::ShapeOutsideImage,
        );
        assert_eq!(p.field.as_deref(), Some("masks[0].shapes[0]"), "{still}");
    }
    for animated in ["assets/anim.gif", "assets/anim.webp", "assets/anim.png"] {
        let p = assert_one(
            &occlusion(animated, RECT),
            ErrorCode::OcclusionImageAnimated,
        );
        assert_eq!(p.field.as_deref(), Some("image.src"));
    }
    for unusable in ["assets/a.mp3", "assets/unsized.svg"] {
        let p = assert_one(
            &occlusion(unusable, RECT),
            ErrorCode::OcclusionImageUnusable,
        );
        assert_eq!(p.field.as_deref(), Some("image.src"), "{unusable}");
    }
    assert_one(&occlusion("assets/nope.png", RECT), ErrorCode::AssetMissing);
    assert_one(
        &occlusion("https://x.y/a.png", RECT),
        ErrorCode::AssetPathInvalid,
    );
    assert_one(
        &note(
            "type: occlusion\nimage: {src: assets/still.png, alt: \" \"}\nmasks: [{id: m, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 2, h: 2}]}]",
        ),
        ErrorCode::FieldBlankText,
    );
}

#[test]
fn occlusion_masks() {
    assert_one(
        &note("type: occlusion\nimage: {src: assets/still.png, alt: x}\nmasks: []"),
        ErrorCode::FieldEmptyList,
    );
    let p = assert_one(
        &occlusion("assets/still.png", ""),
        ErrorCode::FieldEmptyList,
    );
    assert_eq!(p.field.as_deref(), Some("masks[0].shapes"));
    let dup = note(&format!(
        "type: occlusion\nimage: {{src: assets/still.png, alt: x}}\nmasks:\n  - {{id: m, answer: a, shapes: [{RECT}]}}\n  - {{id: m, answer: b, shapes: [{RECT}]}}"
    ));
    let p = assert_one(&dup, ErrorCode::IdDuplicateMask);
    assert_eq!(p.field.as_deref(), Some("masks[1].id"));
    assert_eq!(p.fix.as_deref(), Some("id: m-2"));
    let bad_id = note(&format!(
        "type: occlusion\nimage: {{src: assets/still.png, alt: x}}\nmasks:\n  - {{id: \"m:1\", answer: a, shapes: [{RECT}]}}"
    ));
    assert_one(&bad_id, ErrorCode::IdInvalid);
    // Same mask ID in two notes is fine.
    let two = format!(
        "notes:\n  - {{id: a, type: occlusion, image: {{src: assets/still.png, alt: x}}, masks: [{{id: m, answer: a, shapes: [{RECT}]}}]}}\n  - {{id: b, type: occlusion, image: {{src: assets/still.png, alt: x}}, masks: [{{id: m, answer: a, shapes: [{RECT}]}}]}}\n"
    );
    assert_ok(&two);
}

#[test]
fn occlusion_geometry() {
    let img = "assets/still.png"; // 100×80
    let p = assert_one(
        &occlusion(img, "{kind: rect, x: 10, y: 10, w: 0, h: 20}"),
        ErrorCode::ShapeSize,
    );
    assert_eq!(p.field.as_deref(), Some("masks[0].shapes[0].w"));
    assert_one(
        &occlusion(img, "{kind: ellipse, x: 10, y: 10, w: 20, h: -5}"),
        ErrorCode::ShapeSize,
    );
    for x in [".inf", ".nan"] {
        let p = assert_one(
            &occlusion(img, &format!("{{kind: rect, x: {x}, y: 10, w: 20, h: 20}}")),
            ErrorCode::ShapeNotFinite,
        );
        assert_eq!(p.field.as_deref(), Some("masks[0].shapes[0]"), "{x}");
    }
    // Outside the image, and touching only the edge.
    assert_one(
        &occlusion(img, "{kind: rect, x: 100, y: 10, w: 20, h: 20}"),
        ErrorCode::ShapeOutsideImage,
    );
    assert_one(
        &occlusion(img, "{kind: rect, x: -20, y: 10, w: 20, h: 20}"),
        ErrorCode::ShapeOutsideImage,
    );
    assert_one(
        &occlusion(img, "{kind: ellipse, x: -20, y: -20, w: 22, h: 22}"),
        ErrorCode::ShapeOutsideImage,
    );
    // Near misses: partly outside is clipped and valid; fractional coordinates.
    assert_ok(&occlusion(
        img,
        "{kind: rect, x: -20, y: -20, w: 25, h: 25}",
    ));
    assert_ok(&occlusion(
        img,
        "{kind: ellipse, x: 90.5, y: 70.25, w: 30, h: 30}",
    ));
    // Polygons.
    let p = assert_one(
        &occlusion(img, "{kind: polygon, points: [[0, 0], [10, 0]]}"),
        ErrorCode::ShapePolygonPoints,
    );
    assert_eq!(p.field.as_deref(), Some("masks[0].shapes[0].points"));
    let p = assert_one(
        &occlusion(
            img,
            "{kind: polygon, points: [[0, 0], [10, 10], [10, 0], [0, 10]]}",
        ),
        ErrorCode::ShapeSelfIntersecting,
    );
    assert_eq!(p.field.as_deref(), Some("masks[0].shapes[0].points"));
    assert_one(
        &occlusion(img, "{kind: polygon, points: [[0, 0], [5, 5], [10, 10]]}"),
        ErrorCode::ShapeSelfIntersecting,
    );
    // A vertex touching an edge that is not its own, and an edge doubling
    // back over the previous one.
    for points in [
        "[[0, 0], [10, 0], [10, 10], [5, 0], [0, 10]]",
        "[[0, 0], [10, 0], [5, 0], [5, 5]]",
    ] {
        let p = assert_one(
            &occlusion(img, &format!("{{kind: polygon, points: {points}}}")),
            ErrorCode::ShapeSelfIntersecting,
        );
        assert_eq!(p.field.as_deref(), Some("masks[0].shapes[0].points"));
    }
    assert_one(
        &occlusion(
            img,
            "{kind: polygon, points: [[200, 200], [300, 200], [250, 300]]}",
        ),
        ErrorCode::ShapeOutsideImage,
    );
    assert_one(
        &occlusion(img, "{kind: polygon, points: [[0, 0], [10, 0], [10]]}"),
        ErrorCode::ShapePolygonPoints,
    );
    assert_ok(&occlusion(
        img,
        "{kind: polygon, points: [[0, 0], [10, 0], [5, 3], [10, 10], [0, 10]]}",
    ));
    assert_ok(&occlusion(
        img,
        "{kind: polygon, points: [[-50, -50], [60, -50], [-50, 60]]}",
    ));
    // Several shapes per mask; each is checked.
    let ps = problems(&occlusion(
        img,
        &format!("{RECT}, {{kind: rect, x: 500, y: 500, w: 1, h: 1}}"),
    ));
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].field.as_deref(), Some("masks[0].shapes[1]"));
}

// ---- Collecting every problem ----------------------------------------------

#[test]
fn every_problem_is_reported() {
    let mut files = package(
        "format: open-deck\nid: bad id\ntitle: T\n",
        "notes:\n  - {id: a, type: prompt_response, prompt: '<p class=\"x\">a</p>', answer: 19, tags: [x/]}\n  - {id: b, type: cloze, text: no cloze}\n  - {id: c, type: occlusion, image: {src: assets/anim.gif, alt: x}, masks: [{id: m, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 0, h: 1}]}]}\n",
    );
    files.insert(
        "notes/b.yaml".into(),
        b"notes:\n  - {id: d, type: prompt_response, prompt: a, answer: b, extra: c}\n".to_vec(),
    );
    files.insert("notes/c.yml".into(), b"notes: []\n".to_vec());
    files.insert("notes/d.yaml".into(), vec![0xFF, 0xFE]);
    let r = check_package(&files);
    // Each problem names its file, note, and field (§11 Validation).
    type Located<'a> = (ErrorCode, Option<&'a str>, Option<&'a str>, Option<&'a str>);
    let mut got: Vec<Located> = r
        .problems
        .iter()
        .map(|p| {
            (
                p.code,
                p.file.as_deref(),
                p.note_id.as_deref(),
                p.field.as_deref(),
            )
        })
        .collect();
    got.sort();
    let a = Some("notes/a.yaml");
    let mut want = vec![
        (ErrorCode::IdInvalid, Some("deck.yaml"), None, Some("id")),
        (ErrorCode::HtmlClassAttribute, a, Some("a"), Some("prompt")),
        (ErrorCode::FieldCoerced, a, Some("a"), Some("answer")),
        (ErrorCode::TagEmptyLevel, a, Some("a"), Some("tags[0]")),
        (ErrorCode::ClozeMissing, a, Some("b"), Some("text")),
        (
            ErrorCode::OcclusionImageAnimated,
            a,
            Some("c"),
            Some("image.src"),
        ),
        (
            ErrorCode::ShapeSize,
            a,
            Some("c"),
            Some("masks[0].shapes[0].w"),
        ),
        (
            ErrorCode::FieldUnknown,
            Some("notes/b.yaml"),
            Some("d"),
            Some("extra"),
        ),
        (
            ErrorCode::PackageNoteFileExtension,
            Some("notes/c.yml"),
            None,
            None,
        ),
        (ErrorCode::PackageNotUtf8, Some("notes/d.yaml"), None, None),
    ];
    want.sort();
    assert_eq!(got, want, "{r}");
    // The text form names the file with the position, the note, the field,
    // and the code, and shows the fix.
    let text = r.to_string();
    let line = text
        .lines()
        .find(|l| l.contains("[field.unquoted_value]"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.starts_with("notes/a.yaml:2:"), "{line}");
    assert!(line.contains("note a") && line.contains("answer"), "{line}");
    assert!(text.contains("fix:\n    answer: \"19\""), "{text}");
}

#[test]
fn notes_with_bad_ids_still_get_checked() {
    let ps = problems("notes:\n  - {id: 12, type: prompt_response, prompt: a, answer: '<img>'}\n");
    let codes: Vec<ErrorCode> = ps.iter().map(|p| p.code).collect();
    assert_eq!(
        codes,
        [ErrorCode::FieldCoerced, ErrorCode::HtmlMediaElement]
    );
    assert_eq!(ps[1].note_index, Some(0));
}

#[test]
fn json_schema_agrees_with_the_validator() {
    // Uses serde_json values converted from YAML-free JSON equivalents of
    // the fixtures.
    let deck_schema: serde_json::Value = serde_json::from_str(DECK_SCHEMA).unwrap();
    let notes_schema: serde_json::Value = serde_json::from_str(NOTES_SCHEMA).unwrap();
    let deck = jsonschema::validator_for(&deck_schema).unwrap();
    let notes = jsonschema::validator_for(&notes_schema).unwrap();

    // Valid: the §13 example and the starter deck, through the model.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kaishi");
    for files in [load_path(dir).unwrap(), starter_deck("me/x", "X")] {
        let p = read_package(&files).unwrap();
        let m = serde_json::json!({"format": "open-deck", "format_version": 1, "id": p.manifest.id, "title": p.manifest.title});
        assert!(deck.is_valid(&m));
        for f in &p.note_files {
            let v = serde_json::json!({ "notes": serde_json::to_value(&f.notes).unwrap() });
            let errors: Vec<String> = notes
                .iter_errors(&v)
                .map(|e| format!("{e} at {}", e.instance_path()))
                .collect();
            assert!(errors.is_empty(), "{errors:#?}\n{v:#}");
        }
    }

    // Invalid documents the schema must reject.
    let bad_notes = [
        serde_json::json!({"notes": [{"id": "a", "type": "prompt_response", "prompt": "p"}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "prompt_response", "prompt": "p", "answer": "a", "promt": "x"}]}),
        serde_json::json!({"notes": [{"id": "a b", "type": "prompt_response", "prompt": "p", "answer": "a"}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "basic", "prompt": "p", "answer": "a"}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "prompt_response", "prompt": "p", "answer": 19}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "prompt_response", "prompt": "p", "answer": [{"label": "only"}]}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "prompt_response", "prompt": "p", "answer": "a", "tags": ["x/"]}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "prompt_response", "prompt": "p", "answer": "a", "media": [{"kind": "image", "src": "assets/x.png"}]}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "prompt_response", "prompt": "p", "answer": "a", "media": [{"kind": "audio", "src": "https://x/a.mp3"}]}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "cloze", "text": "x", "typed": false}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "cloze", "text": "x", "answer": "y"}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "occlusion", "image": {"src": "assets/x.png", "alt": "x"}, "masks": []}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "occlusion", "image": {"src": "assets/x.png", "alt": "x"}, "masks": [{"id": "m", "answer": "a", "shapes": [{"kind": "rect", "x": 1, "y": 1, "w": 0, "h": 1}]}]}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "occlusion", "image": {"src": "assets/x.png", "alt": "x"}, "masks": [{"id": "m", "answer": "a", "shapes": [{"kind": "polygon", "points": [[1, 1], [2, 2]]}]}]}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "occlusion", "image": {"src": "assets/x.png", "alt": "x"}, "hide": "some", "masks": [{"id": "m", "answer": "a", "shapes": [{"kind": "rect", "x": 1, "y": 1, "w": 1, "h": 1}]}]}]}),
    ];
    // Every note matches one note type's schema (`oneOf`), so the first
    // error is at the note; an unknown type is also an error at `type`.
    for (i, b) in bad_notes.iter().enumerate() {
        let paths: Vec<String> = notes
            .iter_errors(b)
            .map(|e| e.instance_path().to_string())
            .collect();
        assert!(!paths.is_empty(), "schema accepted {b}");
        if i == 3 {
            assert!(paths.iter().any(|p| p == "/notes/0/type"), "{b}: {paths:?}");
        } else {
            assert_eq!(paths[0], "/notes/0", "{b}: {paths:?}");
        }
    }
    for (b, path) in [
        (serde_json::json!({"format": "open-deck", "id": "a/b"}), ""),
        (
            serde_json::json!({"format": "open-deck", "id": "a/b", "title": "T", "format_version": 2}),
            "/format_version",
        ),
        (
            serde_json::json!({"format": "open-deck", "id": "a/b", "title": "T", "author": "me"}),
            "",
        ),
        (
            serde_json::json!({"format": "open-deck", "id": "a/b", "title": " "}),
            "/title",
        ),
    ] {
        let first = deck
            .iter_errors(&b)
            .next()
            .unwrap_or_else(|| panic!("schema accepted {b}"));
        assert_eq!(first.instance_path().to_string(), path, "{b}");
    }
    // Near misses accepted by the schema.
    for g in [
        serde_json::json!({"notes": []}),
        serde_json::json!({"notes": [{"id": "a", "type": "prompt_response", "prompt": [{"media": [{"kind": "audio", "src": "assets/a.mp3", "side": "front"}]}], "answer": [{"label": "L", "html": "x"}], "tags": ["jlpt/n5"], "media": []}]}),
        serde_json::json!({"notes": [{"id": "a", "type": "cloze", "text": "x", "typed": true}]}),
    ] {
        assert!(notes.is_valid(&g), "schema rejected {g}");
    }
}

// ---- Large and hostile input (found by stress and fuzz tests) ----------

#[test]
fn html_fix_shows_only_the_text_around_the_change() {
    // One long line with a problem every byte: each fix used to repeat the
    // whole line, so the report grew with the square of the line.
    let line = "a&".repeat(2000);
    let ps = problems(&pr(&format!("prompt: a\nanswer: |\n  {line}")));
    assert_eq!(ps.len(), 2000);
    for p in &ps {
        assert_eq!(p.code, ErrorCode::HtmlUnescapedAmp);
        let fix = p.fix.as_deref().unwrap();
        assert!(fix.len() <= 200 && fix.contains("&amp;"), "{fix}");
    }
    // A short line still shows in full.
    let p = html_code("a & b", ErrorCode::HtmlUnescapedAmp);
    assert_eq!(p.fix.as_deref(), Some("a &amp; b"));
}

#[test]
fn deep_markup_is_reported_where_it_gets_too_deep() {
    // A browser nests `rt` outside `ruby`; the checker must too.
    let html = "<rt>".repeat(100);
    let p = html_code(&html, ErrorCode::HtmlTooDeep);
    // At the 65th element: six spaces of block indent, then 64 tags.
    assert_eq!(p.column, Some(7 + 4 * 64));
    // Too deep to find its clozes: no extra "no cloze" problem.
    let text = format!("{}<span data-cloze=\"c1\">x</span>", "<b>".repeat(70));
    let ps = problems(&note(&format!("type: cloze\ntext: '{text}'")));
    let codes: Vec<ErrorCode> = ps.iter().map(|p| p.code).collect();
    assert!(codes.contains(&ErrorCode::HtmlTooDeep), "{codes:?}");
    assert!(!codes.contains(&ErrorCode::ClozeMissing), "{codes:?}");
    // Every unknown element is still listed.
    let ps = problems(&pr(&format!("prompt: a\nanswer: '{}'", "<x>".repeat(100))));
    assert_eq!(
        ps.iter()
            .filter(|p| p.code == ErrorCode::HtmlElementNotAllowed)
            .count(),
        100
    );
    assert_eq!(
        ps.iter()
            .filter(|p| p.code == ErrorCode::HtmlTooDeep)
            .count(),
        1
    );
}

/// Each input is up to a few hundred KB; with work quadratic in its size,
/// each took from several seconds to minutes. Four times the input must
/// take well under sixteen times as long (the fastest of three runs, so a
/// slow machine or a busy one does not matter).
#[test]
fn hostile_input_is_checked_in_linear_time() {
    fn block(html: String) -> String {
        pr(&format!("prompt: a\nanswer: |\n  {html}"))
    }
    fn masks(n: usize) -> String {
        let masks: String = (0..n)
            .map(|i| format!("  - {{id: m{i}, answer: \"<x>\", shapes: [{{kind: rect, x: 1, y: 1, w: 1, h: 1}}]}}\n"))
            .collect();
        note(&format!(
            "type: occlusion\nimage: {{src: assets/still.png, alt: x}}\nmasks:\n{masks}"
        ))
    }
    fn keys(n: usize) -> String {
        let keys: String = (0..n).map(|i| format!("k{i}: x\n")).collect();
        format!("notes: []\n{keys}")
    }
    type Make = fn(usize) -> String;
    let cases: [(&str, Make, usize, ErrorCode); 9] = [
        (
            "nested unknown elements",
            |n| block("<x>".repeat(n)),
            1_875,
            ErrorCode::HtmlElementNotAllowed,
        ),
        (
            "nested rt",
            |n| block("<rt>".repeat(n)),
            1_875,
            ErrorCode::HtmlTooDeep,
        ),
        (
            "nested div",
            |n| block("<div>".repeat(n)),
            1_875,
            ErrorCode::HtmlTooDeep,
        ),
        (
            "many problems in one block",
            |n| block("&\n  ".repeat(n)),
            1_875,
            ErrorCode::HtmlUnescapedAmp,
        ),
        (
            "raw text elements",
            |n| block("<script></script>".repeat(n)),
            625,
            ErrorCode::HtmlElementNotAllowed,
        ),
        ("many masks", masks, 1_000, ErrorCode::HtmlElementNotAllowed),
        // Each attribute problem showed the whole tag without it, and the
        // browser parser compares each attribute with those before it.
        (
            "attributes of one tag",
            |n| {
                let attrs: String = (0..n).map(|i| format!(" a{i}")).collect();
                block(format!("<span{attrs}>x</span>"))
            },
            2_500,
            ErrorCode::HtmlAttributeNotAllowed,
        ),
        (
            "duplicate attributes",
            |n| block(format!("<span{}>x</span>", " title=\"a\"".repeat(n))),
            2_500,
            ErrorCode::HtmlAttributeNotAllowed,
        ),
        ("many keys", keys, 3_750, ErrorCode::FieldUnknown),
    ];
    let fastest = |name: &str, text: &str, code: ErrorCode| {
        (0..3)
            .map(|_| {
                let start = std::time::Instant::now();
                let ps = problems(text);
                let took = start.elapsed();
                assert!(ps.iter().any(|p| p.code == code), "{name}: no {code}");
                took
            })
            .min()
            .unwrap()
    };
    let mut slow = Vec::new();
    for (name, make, n, code) in cases {
        let small = fastest(name, &make(n), code);
        let large = fastest(name, &make(4 * n), code);
        if large > small * 12 {
            slow.push(format!(
                "{name}: {small:?} for {n}, {large:?} for {}",
                4 * n
            ));
        }
    }
    assert!(slow.is_empty(), "{slow:#?}");
}

#[test]
fn messages_cut_text_at_character_boundaries() {
    // Fuzz (deck_yaml): the message quotes the first 20 bytes of `<!…`,
    // which ended inside `�`.
    let p = html_code(
        "<!-\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}",
        ErrorCode::HtmlSyntax,
    );
    assert!(p.message.contains("<!-"), "{}", p.message);
    // A hex color of eight bytes with a two-byte character in it.
    let p = html_code(
        "<span style=\"color: #aaaaa\u{e9}a\">x</span>",
        ErrorCode::HtmlStyleColor,
    );
    assert!(p.fix.is_some());
    html_code(
        "<font color=\"#aaaaa\u{e9}a\">x</font>",
        ErrorCode::HtmlElementNotAllowed,
    );
}

#[test]
fn deep_yaml_nesting_is_an_error_not_a_stack_overflow() {
    // Fuzz (deck_files): block sequences nest without limit (`- - - …`,
    // two bytes a level); dropping the tree overflowed the stack.
    for text in [
        format!("notes:\n{}x\n", "- ".repeat(100_000)),
        format!("notes:\n{}x\n", "- [".repeat(30_000)),
        format!("notes: {}x{}\n", "[".repeat(300), "]".repeat(300)),
    ] {
        let ps = parse_note_file("notes/a.yaml", &text).unwrap_err();
        assert_eq!(ps.len(), 1, "{ps:?}");
        assert_eq!(ps[0].code, ErrorCode::YamlSyntax);
        assert_eq!(ps[0].file.as_deref(), Some("notes/a.yaml"));
    }
    // 200 levels is deep but allowed: the problem is the content.
    let text = format!("notes:\n{}x\n", "- ".repeat(200));
    let ps = parse_note_file("notes/a.yaml", &text).unwrap_err();
    assert_eq!(ps[0].code, ErrorCode::FieldWrongType);
    let deck = format!(
        "format: open-deck\nid: a/b\ntitle: T\nlicense:\n{}x\n",
        "- ".repeat(100_000)
    );
    assert_eq!(
        parse_manifest(&deck).unwrap_err()[0].code,
        ErrorCode::YamlSyntax
    );
}
