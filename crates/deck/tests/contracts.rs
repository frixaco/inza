//! Contracts of DECK_DESIGN that `rules.rs` and `package.rs` do not reach:
//! control characters in every ID kind, Text shown literally, the YAML rules
//! inside `deck.yaml` and nested objects, the rules of every content field,
//! more geometry and ZIP layouts, and a writer round trip of every feature.

use std::path::Path;

use inza_deck::*;

const DECK: &str = "format: open-deck\nid: test/deck\ntitle: Test\n";
const FILE: &str = "notes/a.yaml";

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
    files.insert(FILE.into(), notes.as_bytes().to_vec());
    files
}

fn problems(notes: &str) -> Vec<Problem> {
    check_package(&package(DECK, notes)).problems
}

fn deck_problems(deck: &str) -> Vec<Problem> {
    check_package(&package(deck, "notes: []\n")).problems
}

/// Wraps note fields (a YAML mapping body) in a note file with note `n1`.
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

/// Asserts exactly one problem with `code` in note `n1` of `notes/a.yaml`
/// at `field`, and returns it. Every problem names its file, note, and
/// field (§11 Validation).
#[track_caller]
fn assert_one_at(notes: &str, code: ErrorCode, field: &str) -> Problem {
    let ps = problems(notes);
    let r = Report {
        problems: ps.clone(),
    };
    assert_eq!(ps.len(), 1, "expected only {code}:\n{notes}\n---\n{r}");
    let p = ps[0].clone();
    assert_eq!(p.code, code, "{notes}\n---\n{r}");
    assert_eq!(p.file.as_deref(), Some(FILE), "{r}");
    assert_eq!(p.note_id.as_deref(), Some("n1"), "{r}");
    assert_eq!(p.field.as_deref(), Some(field), "{r}");
    assert!(!p.message.is_empty());
    p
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

/// Control characters as YAML double-quoted escapes, with what they are.
/// C0 (U+0000–U+001F), DEL, and C1 (U+0080–U+009F, including NEL).
const CONTROLS: &[&str] = &[
    "\\0", "\\x01", "\\a", "\\b", "\\t", "\\n", "\\r", "\\e", "\\x1f", "\\x7f", "\\x80", "\\N",
    "\\x9f",
];

// ---- IDs (§5) ---------------------------------------------------------------

#[test]
fn control_characters_are_rejected_in_every_id_kind() {
    for c in CONTROLS {
        let id = format!("\"a{c}b\"");
        // Deck ID.
        let p = assert_deck_one(
            &format!("format: open-deck\nid: {id}\ntitle: T\n"),
            ErrorCode::IdInvalid,
            Some("id"),
        );
        assert!(p.fix.is_some(), "{c}: no fix");
        // Note ID: the note is named by its position and by the ID as
        // written.
        let ps = problems(&format!(
            "notes:\n  - {{id: {id}, type: prompt_response, prompt: a, answer: b}}\n"
        ));
        assert_eq!(
            ps.len(),
            1,
            "{c}: {}",
            Report {
                problems: ps.clone()
            }
        );
        assert_eq!(ps[0].code, ErrorCode::IdInvalid, "{c}");
        assert_eq!(ps[0].field.as_deref(), Some("id"), "{c}");
        assert_eq!(ps[0].file.as_deref(), Some(FILE));
        assert_eq!(ps[0].note_index, Some(0), "{c}");
        let written = ps[0]
            .note_id
            .as_deref()
            .unwrap_or_else(|| panic!("{c}: no note_id"));
        let chars: Vec<char> = written.chars().collect();
        assert!(
            chars.len() == 3 && chars[0] == 'a' && chars[1].is_control() && chars[2] == 'b',
            "{c}: {written:?}"
        );
        // Mask ID.
        assert_one_at(
            &note(&format!(
                "type: occlusion\nimage: {{src: assets/still.png, alt: x}}\nmasks:\n  - {{id: {id}, answer: a, shapes: [{{kind: rect, x: 1, y: 1, w: 5, h: 5}}]}}"
            )),
            ErrorCode::IdInvalid,
            "masks[0].id",
        );
        // Cloze ID, written as the raw character inside the HTML.
        assert_one_at(
            &note(&format!(
                "type: cloze\ntext: \"<span data-cloze=\\\"c{c}1\\\">x</span>\""
            )),
            ErrorCode::ClozeInvalidId,
            "text",
        );
    }
}

#[test]
fn control_character_references_are_rejected_in_cloze_ids() {
    // A character reference is the same character once the HTML is parsed.
    for r in ["&#1;", "&#x1F;", "&#x7F;", "&#9;"] {
        assert_one_at(
            &note(&format!(
                "type: cloze\ntext: '<span data-cloze=\"c{r}1\">x</span>'"
            )),
            ErrorCode::ClozeInvalidId,
            "text",
        );
    }
}

#[test]
fn ids_keep_their_other_rules_in_every_kind() {
    // Unicode whitespace other than ASCII space is whitespace too.
    for bad in ["\"a\\u3000b\"", "\"a\\u00a0b\"", "\"a:b\"", "\"{a}\""] {
        assert_deck_one(
            &format!("format: open-deck\nid: {bad}\ntitle: T\n"),
            ErrorCode::IdInvalid,
            Some("id"),
        );
        assert_one_at(
            &note(&format!(
                "type: occlusion\nimage: {{src: assets/still.png, alt: x}}\nmasks:\n  - {{id: {bad}, answer: a, shapes: [{{kind: rect, x: 1, y: 1, w: 5, h: 5}}]}}"
            )),
            ErrorCode::IdInvalid,
            "masks[0].id",
        );
    }
    // Any script, and IDs are case-sensitive: `M` and `m` are two masks.
    assert_ok(&note(
        "type: occlusion\nimage: {src: assets/still.png, alt: x}\nmasks:\n  - {id: m, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}\n  - {id: M, answer: b, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}\n  - {id: 膝-1, answer: c, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}",
    ));
    assert!(deck_problems("format: open-deck\nid: 作者/デッキ\ntitle: T\n").is_empty());
    // An empty ID is not an ID: it is an empty string (§1).
    let ps = problems("notes:\n  - {id: \"\", type: prompt_response, prompt: a, answer: b}\n");
    let r = Report {
        problems: ps.clone(),
    };
    assert_eq!(ps.len(), 1, "{r}");
    assert_eq!(ps[0].code, ErrorCode::FieldEmptyString, "{r}");
    assert_eq!(ps[0].file.as_deref(), Some(FILE), "{r}");
    assert_eq!(ps[0].field.as_deref(), Some("id"), "{r}");
    assert_eq!(ps[0].note_index, Some(0), "{r}");
    assert_eq!(ps[0].note_id, None, "{r}");
    assert_deck_one(
        "format: open-deck\nid: \"\"\ntitle: T\n",
        ErrorCode::FieldEmptyString,
        Some("id"),
    );
    assert_one_at(
        &note(
            "type: occlusion\nimage: {src: assets/still.png, alt: x}\nmasks:\n  - {id: \"\", answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}",
        ),
        ErrorCode::FieldEmptyString,
        "masks[0].id",
    );
    // Cloze IDs follow the same rules.
    for id in ["c:1", "{c1", "c\u{3000}1"] {
        assert_one_at(
            &cloze(&format!("<span data-cloze=\"{id}\">x</span>")),
            ErrorCode::ClozeInvalidId,
            "text",
        );
    }
}

// ---- Text (§2) --------------------------------------------------------------

#[test]
fn text_is_shown_literally_and_never_parsed_as_html() {
    // Markup in Text is ordinary characters: none of it is an HTML error.
    let deck = "format: open-deck\nid: test/deck\ntitle: \"<b>Kana</b> & 1 < 2\"\ndescription: \"<img src=x> <script>\"\nlicense: \"<!-- CC -->\"\n";
    assert!(deck_problems(deck).is_empty(), "{:?}", deck_problems(deck));
    assert_ok(&pr(
        "prompt:\n  - label: \"<span class=x>a & b</span>\"\n    html: p\nanswer: b\ntyped: \"<b>x</b> & y\"\nmedia:\n  - {kind: image, src: assets/still.png, alt: \"<img> 1 < 2\"}\n  - {kind: audio, src: assets/a.mp3, label: \"<audio>\"}",
    ));
    // And it reads back exactly as written.
    let p = read_package(&package(deck, "notes: []\n")).unwrap();
    assert_eq!(p.manifest.title, "<b>Kana</b> & 1 < 2");
    assert_eq!(p.manifest.license.as_deref(), Some("<!-- CC -->"));
    // Text still needs a non-whitespace character, in every Text field.
    for (field, yaml) in [
        ("description", "description: \" \""),
        ("license", "license: \"\\t\""),
    ] {
        assert_deck_one(
            &format!("{DECK}{yaml}\n"),
            ErrorCode::FieldBlankText,
            Some(field),
        );
    }
    assert_one_at(
        &pr("prompt: a\nanswer: b\ntyped: \" \""),
        ErrorCode::FieldBlankText,
        "typed",
    );
    assert_one_at(
        &pr("prompt: a\nanswer: b\nmedia: [{kind: audio, src: assets/a.mp3, label: \" \"}]"),
        ErrorCode::FieldBlankText,
        "media[0].label",
    );
    assert_one_at(
        &pr("prompt: a\nanswer: b\nmedia: [{kind: image, src: assets/still.png, alt: \"\"}]"),
        ErrorCode::FieldEmptyString,
        "media[0].alt",
    );
}

// ---- YAML rules (§1) --------------------------------------------------------

#[test]
fn yaml_rules_apply_to_deck_yaml() {
    assert_deck_one(
        &format!("{DECK}title: Again\n"),
        ErrorCode::YamlDuplicateKey,
        Some("title"),
    );
    let ps = deck_problems("format: open-deck\nid: &d test/deck\ntitle: *d\n");
    let codes: Vec<ErrorCode> = ps.iter().map(|p| p.code).collect();
    assert_eq!(codes, [ErrorCode::YamlAnchor, ErrorCode::YamlAlias]);
    assert!(ps.iter().all(|p| p.file.as_deref() == Some("deck.yaml")));
    assert_deck_one(
        "format: open-deck\nid: test/deck\ntitle: !!str Test\n",
        ErrorCode::YamlTag,
        Some("title"),
    );
    assert!(
        deck_problems("<<: {format: open-deck}\nid: test/deck\ntitle: T\n")
            .iter()
            .any(|p| p.code == ErrorCode::YamlMergeKey)
    );
    // Omit an optional field instead of writing null.
    for v in ["null", "~", ""] {
        assert_deck_one(
            &format!("{DECK}description: {v}\n"),
            ErrorCode::FieldNull,
            Some("description"),
        );
    }
    assert_deck_one(
        "format: open-deck\nid: test/deck\ntitle: \"\"\n",
        ErrorCode::FieldEmptyString,
        Some("title"),
    );
    // No coercion: `format_version` is the integer 1, not a float or string.
    for v in ["1.0", "true", "\"1\""] {
        assert_deck_one(
            &format!("{DECK}format_version: {v}\n"),
            ErrorCode::FieldWrongType,
            Some("format_version"),
        );
    }
    assert_deck_one(
        &format!("{DECK}format_version: 0\n"),
        ErrorCode::FormatVersionUnsupported,
        Some("format_version"),
    );
    assert_deck_one(
        "format: open-deck\nid: 2024\ntitle: T\n",
        ErrorCode::FieldCoerced,
        Some("id"),
    );
}

#[test]
fn yaml_rules_apply_at_every_depth() {
    // Duplicate keys in a media item, a shape, and an image.
    assert_one_at(
        &pr(
            "prompt: a\nanswer: b\nmedia:\n  - kind: audio\n    src: assets/a.mp3\n    src: assets/a.mp3",
        ),
        ErrorCode::YamlDuplicateKey,
        "media[0].src",
    );
    let occ = |shape: &str| {
        note(&format!(
            "type: occlusion\nimage: {{src: assets/still.png, alt: x}}\nmasks:\n  - id: m\n    answer: a\n    shapes:\n      - {shape}"
        ))
    };
    assert_one_at(
        &occ("{kind: rect, x: 1, y: 1, w: 5, h: 5, w: 6}"),
        ErrorCode::YamlDuplicateKey,
        "masks[0].shapes[0].w",
    );
    // Anchors, aliases, and tags inside nested objects.
    assert_one_at(
        &pr("prompt: a\nanswer:\n  - html: !!str b"),
        ErrorCode::YamlTag,
        "answer[0].html",
    );
    assert_one_at(
        &occ("{kind: rect, x: 1, y: 1, w: 5, h: !!int 5}"),
        ErrorCode::YamlTag,
        "masks[0].shapes[0].h",
    );
    assert!(
        problems(&pr(
            "prompt: a\nanswer: b\nmedia:\n  - &m {kind: audio, src: assets/a.mp3}\n  - *m"
        ))
        .iter()
        .any(|p| p.code == ErrorCode::YamlAlias && p.field.as_deref() == Some("media[1]"))
    );
    assert!(
        problems(&pr(
            "prompt: a\nanswer: b\nmedia:\n  - {<<: {kind: audio}, src: assets/a.mp3}"
        ))
        .iter()
        .any(|p| p.code == ErrorCode::YamlMergeKey)
    );
    // Null and empty strings inside parts, media, and masks.
    assert_one_at(
        &pr("prompt: a\nanswer:\n  - {html: b, label: null}"),
        ErrorCode::FieldNull,
        "answer[0].label",
    );
    assert_one_at(
        &pr("prompt: a\nanswer: b\nmedia: [{kind: audio, src: assets/a.mp3, side: ~}]"),
        ErrorCode::FieldNull,
        "media[0].side",
    );
    assert_one_at(
        &pr("prompt: a\nanswer:\n  - {html: \"\"}"),
        ErrorCode::FieldEmptyString,
        "answer[0].html",
    );
    // No coercion of numbers and booleans in nested Text and enum fields.
    assert_one_at(
        &pr("prompt: a\nanswer:\n  - {html: b, label: 2}"),
        ErrorCode::FieldCoerced,
        "answer[0].label",
    );
    assert_one_at(
        &pr("prompt: a\nanswer: b\nmedia: [{kind: audio, src: assets/a.mp3, label: true}]"),
        ErrorCode::FieldCoerced,
        "media[0].label",
    );
    assert!(
        problems(&note(
            "type: occlusion\nimage: {src: assets/still.png, alt: x}\nmasks:\n  - {id: 1, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}"
        ))
        .iter()
        .any(|p| p.code == ErrorCode::FieldCoerced && p.field.as_deref() == Some("masks[0].id"))
    );
    // Null for a required field is an error at that field.
    let ps = problems(&pr("prompt: a\nanswer: null"));
    assert!(!ps.is_empty());
    assert!(
        ps.iter().all(|p| p.field.as_deref() == Some("answer")),
        "{ps:?}"
    );
}

/// Every content field, as `(note type body, field path prefix)` with a
/// `{}` where the content goes.
const CONTENT_FIELDS: &[(&str, &str)] = &[
    ("type: prompt_response\nprompt: {}\nanswer: b", "prompt"),
    ("type: prompt_response\nprompt: a\nanswer: {}", "answer"),
    (
        "type: prompt_response\nprompt: a\nanswer: b\nhint: {}",
        "hint",
    ),
    (
        "type: prompt_response\nprompt: a\nanswer: b\nreverse: {}",
        "reverse",
    ),
    (
        "type: prompt_response\nprompt: a\nanswer: b\npersonal: {}",
        "personal",
    ),
    (
        "type: cloze\ntext: <span data-cloze=\"c1\">x</span>\nextra: {}",
        "extra",
    ),
    (
        "type: occlusion\nprompt: {}\nimage: {src: assets/still.png, alt: x}\nmasks: [{id: m, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}]",
        "prompt",
    ),
    (
        "type: occlusion\nextra: {}\nimage: {src: assets/still.png, alt: x}\nmasks: [{id: m, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}]",
        "extra",
    ),
    (
        "type: occlusion\nimage: {src: assets/still.png, alt: x}\nmasks: [{id: m, answer: {}, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}]",
        "masks[0].answer",
    ),
];

fn in_field(body: &str, content: &str) -> String {
    note(&body.replace("{}", content))
}

#[test]
fn every_content_field_follows_the_content_rules() {
    for (body, field) in CONTENT_FIELDS {
        // Valid near miss: parts with label, language, and linked media.
        assert_ok(&in_field(
            body,
            "[{label: L, html: x, language: ja, media: [{kind: audio, src: assets/a.mp3}]}]",
        ));
        // Unknown field in a part and in its media.
        assert_one_at(
            &in_field(body, "[{html: x, lable: L}]"),
            ErrorCode::FieldUnknown,
            &format!("{field}[0].lable"),
        );
        assert_one_at(
            &in_field(
                body,
                "[{html: x, media: [{kind: audio, src: assets/a.mp3, volume: 1}]}]",
            ),
            ErrorCode::FieldUnknown,
            &format!("{field}[0].media[0].volume"),
        );
        // A part with only a label, and an empty content list.
        assert_one_at(
            &in_field(body, "[{html: y}, {label: L}]"),
            ErrorCode::PartEmpty,
            &format!("{field}[1]"),
        );
        assert_one_at(&in_field(body, "[]"), ErrorCode::FieldEmptyList, field);
        // HTML is checked in every field.
        assert_one_at(
            &in_field(body, "'<p class=\"x\">a</p>'"),
            ErrorCode::HtmlClassAttribute,
            field,
        );
        // `data-cloze` is valid only in the `text` of a cloze note.
        let p = assert_one_at(
            &in_field(body, "'<span data-cloze=\"c1\">a</span>'"),
            ErrorCode::ClozeOutsideText,
            field,
        );
        assert_eq!(p.fix.as_deref(), Some("<span>"));
        // Asset rules in every field.
        assert_one_at(
            &in_field(
                body,
                "[{html: x, media: [{kind: audio, src: \"assets/../a.mp3\"}]}]",
            ),
            ErrorCode::AssetPathInvalid,
            &format!("{field}[0].media[0].src"),
        );
        assert_one_at(
            &in_field(
                body,
                "[{html: x, media: [{kind: audio, src: assets/none.mp3}]}]",
            ),
            ErrorCode::AssetMissing,
            &format!("{field}[0].media[0].src"),
        );
        assert_one_at(
            &in_field(body, "[{html: x, language: english}]"),
            ErrorCode::LanguageInvalid,
            &format!("{field}[0].language"),
        );
    }
}

#[test]
fn media_side_follows_the_visibility_of_each_field() {
    // §8 tables: the sides on which each field is visible.
    for (body, field) in CONTENT_FIELDS {
        let (front, back) = match *field {
            "prompt" | "reverse" => (true, true),
            "hint" => (true, false),
            _ => (false, true),
        };
        for (side, visible) in [("front", front), ("back", back), ("both", true)] {
            let notes = in_field(
                body,
                &format!(
                    "[{{html: x, media: [{{kind: audio, src: assets/a.mp3, side: {side}}}]}}]"
                ),
            );
            if visible {
                assert_ok(&notes);
            } else {
                let p = assert_one_at(
                    &notes,
                    ErrorCode::MediaSideNeverVisible,
                    &format!("{field}[0].media[0].side"),
                );
                let other = if side == "front" { "back" } else { "front" };
                assert_eq!(p.fix, Some(format!("side: {other}")), "{field} {side}");
            }
        }
    }
}

#[test]
fn hint_must_be_valid_on_its_own() {
    // `hint` shows only on the front, so it never counts for the reveal rule
    // of `prompt`.
    assert_one_at(
        &pr(
            "prompt: [{media: [{kind: audio, src: assets/a.mp3, side: back}]}]\nanswer: b\nhint: h",
        ),
        ErrorCode::ContentNothingOnFront,
        "prompt",
    );
    // A media-only reverse with an image visible on the front shows something.
    assert_ok(&pr(
        "prompt: a\nanswer: b\nreverse: [{media: [{kind: image, src: assets/still.png, alt: x, side: front}]}]",
    ));
}

// ---- Tags (§3) --------------------------------------------------------------

#[test]
fn tag_rules() {
    // A tag is non-empty, and every whitespace character counts.
    assert_one_at(
        &pr("prompt: a\nanswer: b\ntags: [\"\"]"),
        ErrorCode::FieldEmptyString,
        "tags[0]",
    );
    for ws in ["\\t", "\\u3000", "\\u00a0", "\\n", "\\N"] {
        assert_one_at(
            &pr(&format!("prompt: a\nanswer: b\ntags: [\"jlpt{ws}n5\"]")),
            ErrorCode::TagWhitespace,
            "tags[0]",
        );
    }
    // Levels: `a/` and `/a` and `a//b` and a lone `/`.
    for bad in ["\"a/\"", "\"/a\"", "\"a//b\"", "\"/\"", "\"a/b/\""] {
        assert_one_at(
            &pr(&format!("prompt: a\nanswer: b\ntags: [{bad}]")),
            ErrorCode::TagEmptyLevel,
            "tags[0]",
        );
    }
    // A parent and its child are two tags, not a duplicate; case matters.
    assert_ok(&pr(
        "prompt: a\nanswer: b\ntags: [jlpt, jlpt/n5, jlpt/n5/vocab, Jlpt]",
    ));
    assert_one_at(
        &pr("prompt: a\nanswer: b\ntags: [jlpt/n5, jlpt/n5]"),
        ErrorCode::TagDuplicate,
        "tags[1]",
    );
    // The same tag in two notes is fine.
    assert_ok(
        "notes:\n  - {id: a, type: prompt_response, prompt: p, answer: a, tags: [x]}\n  - {id: b, type: prompt_response, prompt: p, answer: a, tags: [x]}\n",
    );
    // check_tag agrees with the validator.
    assert!(check_tag("jlpt/n5").is_ok());
    for bad in ["", "a b", "a/", "/a", "a//b", "a\u{3000}b"] {
        assert!(check_tag(bad).is_err(), "{bad:?}");
    }
}

// ---- Cloze (§8) -------------------------------------------------------------

fn cloze(text: &str) -> String {
    note(&format!("type: cloze\ntext: '{text}'"))
}

#[test]
fn cloze_edge_cases() {
    // Nested with the same ID is still nested.
    assert_one_at(
        &cloze("<span data-cloze=\"c1\">a <span data-cloze=\"c1\">b</span></span>"),
        ErrorCode::ClozeNested,
        "text",
    );
    // Nested one level down, inside an ordinary element.
    assert_one_at(
        &cloze("<span data-cloze=\"c1\">a <b><span data-cloze=\"c2\">b</span></b></span>"),
        ErrorCode::ClozeNested,
        "text",
    );
    // An answer of only a line break has no text.
    assert_one_at(
        &cloze("x <span data-cloze=\"c1\"><br></span>"),
        ErrorCode::ClozeEmptyAnswer,
        "text",
    );
    assert_one_at(
        &cloze("x <span data-cloze=\"c1\">&nbsp;</span>"),
        ErrorCode::ClozeEmptyAnswer,
        "text",
    );
    // An empty hint is an empty title.
    assert_one_at(
        &cloze("<span data-cloze=\"c1\" title=\"\">x</span>"),
        ErrorCode::ClozeEmptyHint,
        "text",
    );
    // The hint is plain text: markup characters in it are just characters.
    assert_ok(&cloze(
        "<span data-cloze=\"c1\" title=\"&lt;b&gt; 1 &amp; 2\">x</span>",
    ));
    // Inline HTML in the answer is fine.
    assert_ok(&cloze(
        "<span data-cloze=\"c1\"><b>bold</b> <ruby>私<rt>わたし</rt></ruby> <code>x</code></span>",
    ));
    // The cloze may be in any part of the text; a part without one is fine.
    assert_ok(&note(
        "type: cloze\ntext:\n  - html: Intro.\n  - html: <span data-cloze=\"c1\">x</span>",
    ));
    // `text` with only a media part has no cloze.
    assert_one_at(
        &note("type: cloze\ntext: [{media: [{kind: audio, src: assets/a.mp3}]}]"),
        ErrorCode::ClozeMissing,
        "text",
    );
    // `data-cloze` is valid only on `span`, also inside the cloze text.
    for el in ["mark", "div", "code"] {
        assert_one_at(
            &cloze(&format!("<{el} data-cloze=\"c1\">x</{el}>")),
            ErrorCode::ClozeNotSpan,
            "text",
        );
    }
}

#[test]
fn cloze_text_follows_the_content_rules() {
    let span = "<span data-cloze=\\\"c1\\\">x</span>";
    assert_one_at(
        &note("type: cloze\ntext: []"),
        ErrorCode::FieldEmptyList,
        "text",
    );
    assert_one_at(
        &note(&format!(
            "type: cloze\ntext: [{{html: \"{span}\", lable: L}}]"
        )),
        ErrorCode::FieldUnknown,
        "text[0].lable",
    );
    // `text` shows on the front and the back, so every side is valid.
    for side in ["front", "back", "both"] {
        assert_ok(&note(&format!(
            "type: cloze\ntext: [{{html: \"{span}\", media: [{{kind: audio, src: assets/a.mp3, side: {side}}}]}}]"
        )));
    }
}

// ---- Occlusion geometry (§8) ------------------------------------------------

fn occlusion(shapes: &str) -> String {
    // assets/still.png is 100×80.
    note(&format!(
        "type: occlusion\nimage: {{src: assets/still.png, alt: Diagram}}\nmasks:\n  - id: m1\n    answer: A\n    shapes: [{shapes}]"
    ))
}

#[test]
fn occlusion_geometry_edges() {
    for (shape, field) in [
        (
            "{kind: rect, x: 1, y: 1, w: 5, h: 0}",
            "masks[0].shapes[0].h",
        ),
        (
            "{kind: ellipse, x: 1, y: 1, w: 0, h: 5}",
            "masks[0].shapes[0].w",
        ),
        (
            "{kind: ellipse, x: 1, y: 1, w: 5, h: -0.5}",
            "masks[0].shapes[0].h",
        ),
    ] {
        assert_one_at(&occlusion(shape), ErrorCode::ShapeSize, field);
    }
    // A shape that covers the whole image overlaps it, though no corner or
    // edge of the shape is inside the image.
    for shape in [
        "{kind: rect, x: -10, y: -10, w: 200, h: 200}",
        "{kind: ellipse, x: -500, y: -500, w: 1100, h: 1100}",
        "{kind: polygon, points: [[-1000, -1000], [1000, -1000], [0, 1000]]}",
    ] {
        assert_ok(&occlusion(shape));
    }
    // A polygon whose edges cross the image but whose points are all outside.
    assert_ok(&occlusion(
        "{kind: polygon, points: [[-10, 40], [50, -10], [110, 40], [50, 90]]}",
    ));
    // Touching only at a corner or along an edge is not an overlap.
    assert_one_at(
        &occlusion("{kind: polygon, points: [[100, 80], [120, 80], [110, 100]]}"),
        ErrorCode::ShapeOutsideImage,
        "masks[0].shapes[0]",
    );
    assert_one_at(
        &occlusion("{kind: rect, x: 0, y: 80, w: 100, h: 10}"),
        ErrorCode::ShapeOutsideImage,
        "masks[0].shapes[0]",
    );
    // Self-intersection through the closing edge (last point to first).
    assert_one_at(
        &occlusion("{kind: polygon, points: [[0, 0], [40, 0], [0, 40], [40, 40]]}"),
        ErrorCode::ShapeSelfIntersecting,
        "masks[0].shapes[0].points",
    );
    // A repeated point makes a zero-length edge.
    assert_one_at(
        &occlusion("{kind: polygon, points: [[0, 0], [40, 0], [40, 0], [0, 40]]}"),
        ErrorCode::ShapeSelfIntersecting,
        "masks[0].shapes[0].points",
    );
    // A concave polygon is fine.
    assert_ok(&occlusion(
        "{kind: polygon, points: [[0, 0], [60, 0], [60, 60], [30, 20], [0, 60]]}",
    ));
    // Points are pairs.
    assert_one_at(
        &occlusion("{kind: polygon, points: [[0, 0], [10, 0], [5, 5, 5]]}"),
        ErrorCode::ShapePolygonPoints,
        "masks[0].shapes[0].points[2]",
    );
    // A polygon has no x; a rect needs all four numbers.
    assert_one_at(
        &occlusion("{kind: polygon, points: [[0, 0], [10, 0], [0, 10]], x: 1}"),
        ErrorCode::FieldUnknown,
        "masks[0].shapes[0].x",
    );
    assert_one_at(
        &occlusion("{kind: rect, x: 1, y: 1, w: 5}"),
        ErrorCode::FieldMissing,
        "masks[0].shapes[0].h",
    );
    // A mask needs an answer.
    assert_one_at(
        &note(
            "type: occlusion\nimage: {src: assets/still.png, alt: x}\nmasks: [{id: m, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}]",
        ),
        ErrorCode::FieldMissing,
        "masks[0].answer",
    );
}

#[test]
fn occlusion_image_is_exactly_src_and_alt() {
    assert_one_at(
        &note(
            "type: occlusion\nimage: {src: assets/still.png}\nmasks: [{id: m, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}]",
        ),
        ErrorCode::FieldMissing,
        "image.alt",
    );
    assert_one_at(
        &note(
            "type: occlusion\nimage: {src: assets/still.png, alt: x, side: front}\nmasks: [{id: m, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}]",
        ),
        ErrorCode::FieldUnknown,
        "image.side",
    );
    // `hide` values.
    assert_one_at(
        &note(
            "type: occlusion\nhide: All\nimage: {src: assets/still.png, alt: x}\nmasks: [{id: m, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}]",
        ),
        ErrorCode::HideUnknown,
        "hide",
    );
}

// ---- Package layout (§1) ----------------------------------------------------

#[test]
fn zip_layout_edges() {
    let base = package(DECK, "notes: []\n");
    // deck.yaml two levels down is not at the root or in one directory.
    let mut deep = Files::new();
    for (k, v) in &base {
        deep.insert(format!("a/b/{k}"), v.clone());
    }
    let r = check_package(&files_from_zip(&files_to_zip(&deep)).unwrap());
    assert_eq!(r.problems[0].code, ErrorCode::PackageMissingDeckYaml, "{r}");
    // One top-level directory: its name is not part of the paths.
    let mut one = Files::new();
    for (k, v) in &base {
        one.insert(format!("my deck/{k}"), v.clone());
    }
    let r = check_package(&files_from_zip(&files_to_zip(&one)).unwrap());
    assert!(r.is_ok(), "{r}");
    // A media path still starts with `assets/`, not with the directory.
    let mut one = Files::new();
    for (k, v) in &package(
        DECK,
        &pr("prompt: a\nanswer: b\nmedia: [{kind: audio, src: assets/a.mp3}]"),
    ) {
        one.insert(format!("d/{k}"), v.clone());
    }
    let p = read_package(&one).unwrap_or_else(|r| panic!("{r}"));
    assert_eq!(p.notes().next().unwrap().media[0].src, "assets/a.mp3");
    assert!(p.assets.contains_key("assets/a.mp3"));
}

#[test]
fn load_order_compares_code_points_not_bytes_or_case() {
    let mut files = Files::new();
    files.insert("deck.yaml".into(), DECK.as_bytes().to_vec());
    let n = |id: &str| {
        format!("notes:\n  - {{id: {id}, type: prompt_response, prompt: p, answer: a}}\n  - {{id: {id}-2, type: prompt_response, prompt: p, answer: a}}\n").into_bytes()
    };
    // U+FF21 (fullwidth A, 3 UTF-8 bytes) sorts after U+00E9 (é, 2 bytes),
    // and U+10000 after U+FFFF: code point order equals UTF-8 byte order,
    // unlike UTF-16 order, where U+10000 sorts before U+FFFF.
    files.insert("notes/\u{10000}.yaml".into(), n("e"));
    files.insert("notes/\u{FFFF}.yaml".into(), n("d"));
    files.insert("notes/\u{FF21}.yaml".into(), n("c"));
    files.insert("notes/é.yaml".into(), n("b"));
    files.insert("notes/B.yaml".into(), n("a0"));
    files.insert("notes/a.yaml".into(), n("a1"));
    // `b.` sorts before `b/`: whole paths are compared, not directories
    // first.
    files.insert("notes/b/z.yaml".into(), n("a3"));
    files.insert("notes/b.yaml".into(), n("a2"));
    let p = read_package(&files).unwrap_or_else(|r| panic!("{r}"));
    let ids: Vec<&str> = p.notes().map(|n| n.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "a0", "a0-2", "a1", "a1-2", "a2", "a2-2", "a3", "a3-2", "b", "b-2", "c", "c-2", "d",
            "d-2", "e", "e-2"
        ]
    );
    // Cards follow the same order.
    let cards: Vec<String> = p.cards().into_iter().map(|c| c.note_id).collect();
    assert_eq!(cards, ids);
}

// ---- Cards (§9) -------------------------------------------------------------

#[test]
fn card_identity_and_order() {
    let notes = "notes:\n  - {id: z, type: cloze, text: '<span data-cloze=\"c2\">a</span><span data-cloze=\"c10\">b</span><span data-cloze=\"c2\">c</span><span data-cloze=\"c1\">d</span>'}\n  - {id: a, type: prompt_response, prompt: p, answer: a, reverse: r}\n  - id: o\n    type: occlusion\n    image: {src: assets/still.png, alt: x}\n    masks:\n      - {id: z, answer: a, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}\n      - {id: a, answer: b, shapes: [{kind: rect, x: 1, y: 1, w: 5, h: 5}]}\n";
    let p = read_package(&package(DECK, notes)).unwrap_or_else(|r| panic!("{r}"));
    let cards: Vec<(String, String, String)> = p
        .cards()
        .into_iter()
        .map(|c| (c.deck_id, c.note_id, c.variant_id))
        .collect();
    let c = |n: &str, v: &str| ("test/deck".to_string(), n.to_string(), v.to_string());
    // File order, not ID order; clozes by first appearance, not by number;
    // masks in list order.
    assert_eq!(
        cards,
        [
            c("z", "c2"),
            c("z", "c10"),
            c("z", "c1"),
            c("a", ""),
            c("a", "reverse"),
            c("o", "z"),
            c("o", "a"),
        ]
    );
}

// ---- Writer (§11 Export) ----------------------------------------------------

const RICH_NOTES: &str = r#"notes:
  - id: pr-1
    type: prompt_response
    language: ja
    tags: [jlpt/n5, "日本語"]
    prompt:
      - html: 私
        language: ja
        media:
          - {kind: audio, src: assets/a.mp3, side: back, label: "- Word: audio"}
    answer:
      - {label: Meaning, html: "I # not a comment"}
      - media: [{kind: image, src: assets/still.png, alt: "'quoted' \"alt\""}]
    hint: [{html: "<b>first</b> letter", media: [{kind: audio, src: assets/a.mp3, side: front}]}]
    typed: "  spaced  "
    reverse: I
    media: [{kind: video, src: assets/a.mp3, side: front}]
  - id: cl-1
    type: cloze
    typed: true
    text:
      - html: |
          <p>Line one with <span data-cloze="c1" title="hint: x">a</span></p>
          <pre><code data-language="rust">let x = 1;
              indented();</code></pre>
      - html: '<span style="color: blue">der</span> <span data-cloze="c2">b</span>'
    extra: "x: y"
"#;

const RICH_OCCLUSION: &str = r#"notes:
  - id: oc-1
    type: occlusion
    hide: one
    prompt: Name it.
    image: {src: assets/still.png, alt: Diagram}
    extra: More.
    masks:
      - id: m1
        answer: [{html: A, media: [{kind: audio, src: assets/a.mp3, side: back}]}]
        shapes:
          - {kind: rect, x: 0.1, y: 3.25, w: 12.5, h: 0.0000001}
          - {kind: ellipse, x: 50, y: 40, w: 123456789.123, h: 1e-3}
      - id: m2
        answer: B
        shapes:
          - {kind: polygon, points: [[0, 0], [99.99, 0.5], [50, 79.875]]}
"#;

#[test]
fn writer_round_trips_every_feature() {
    let mut files = package(
        "format: open-deck\nformat_version: 1\nid: me/rich\ntitle: \"Rich: deck\"\ndescription: \"- starts with a dash\"\nlanguage: en\nlicense: CC BY-SA 4.0\n",
        RICH_NOTES,
    );
    files.insert(
        "notes/sub/dir/occ.yaml".into(),
        RICH_OCCLUSION.as_bytes().to_vec(),
    );
    files.insert("notes/empty.yaml".into(), b"notes: []\n".to_vec());
    let mut p = read_package(&files).unwrap_or_else(|r| panic!("{r}"));
    p.note_files[0].notes[0].personal = Some(vec![Part::html("My <em>mnemonic</em>")]);
    let opts = WriteOptions {
        include_personal: true,
    };
    let written = write_package(&p, &opts);
    let again = read_package(&written).unwrap_or_else(|r| {
        let text: Vec<String> = written
            .iter()
            .filter(|(k, _)| k.ends_with(".yaml"))
            .map(|(k, v)| format!("# {k}\n{}", String::from_utf8_lossy(v)))
            .collect();
        panic!(
            "written package must re-validate:\n{r}\n{}",
            text.join("\n")
        )
    });
    assert_eq!(again, p);
    assert_eq!(again.cards(), p.cards());
    // File paths, including the empty file, are kept.
    let paths: Vec<&str> = again.note_files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        ["notes/a.yaml", "notes/empty.yaml", "notes/sub/dir/occ.yaml"]
    );
    // Every referenced asset is in the package.
    assert!(written.contains_key("assets/a.mp3") && written.contains_key("assets/still.png"));
    // And through a ZIP.
    let zipped = read_package(&files_from_zip(&write_zip(&p, &opts)).unwrap()).unwrap();
    assert_eq!(zipped, p);
    // A model built in code with IDs in any script round-trips too.
    let mut q = p.clone();
    q.note_files[0].notes[0].id = "kaishi-0002-私".into();
    let back = read_package(&write_package(&q, &opts)).unwrap();
    assert_eq!(back.note_files[0].notes[0].id, "kaishi-0002-私");
}

// ---- Safe HTML (§6) ---------------------------------------------------------

/// Each allowed element of §6 in a context where a browser keeps it, with
/// `{a}` where its attributes go.
const HTML_CONTEXTS: &[&str] = &[
    "<p{a}>x</p>",
    "a<br{a}>b",
    "<hr{a}>",
    "<h1{a}>x</h1><h2{a}>x</h2><h3{a}>x</h3><h4{a}>x</h4><h5{a}>x</h5><h6{a}>x</h6>",
    "<div{a}>x</div><blockquote{a}>x</blockquote><pre{a}><code{a}>x</code></pre>",
    "<span{a}>x</span><strong{a}>x</strong><b{a}>x</b><em{a}>x</em><i{a}>x</i><u{a}>x</u><s{a}>x</s>",
    "<ins{a}>x</ins><del{a}>x</del><mark{a}>x</mark><small{a}>x</small><sub{a}>x</sub><sup{a}>x</sup>",
    "<kbd{a}>x</kbd><samp{a}>x</samp><var{a}>x</var><a{a} href=\"https://a.b\">x</a>",
    "<ul{a}><li{a}>x</li></ul><ol{a}><li{a}>x</li></ol><dl{a}><dt{a}>x</dt><dd{a}>y</dd></dl>",
    "<table{a}><caption{a}>c</caption><thead{a}><tr{a}><th{a}>h</th></tr></thead><tbody{a}><tr{a}><td{a}>d</td></tr></tbody><tfoot{a}><tr{a}><td{a}>f</td></tr></tfoot></table>",
    "<ruby{a}>私<rp{a}>(</rp><rt{a}>わたし</rt><rp{a}>)</rp></ruby>",
    "<math{a}><mrow{a}><mi{a}>x</mi><mo{a}>=</mo><mn{a}>1</mn><mtext{a}>t</mtext><mspace{a}/></mrow></math>",
    "<math><mfrac{a}><mi>a</mi><mi>b</mi></mfrac><msqrt{a}><mi>x</mi></msqrt><mroot{a}><mi>x</mi><mn>3</mn></mroot></math>",
    "<math><msub{a}><mi>x</mi><mn>1</mn></msub><msup{a}><mi>x</mi><mn>2</mn></msup><msubsup{a}><mi>x</mi><mn>1</mn><mn>2</mn></msubsup></math>",
    "<math><munder{a}><mo>∑</mo><mi>i</mi></munder><mover{a}><mi>x</mi><mo>^</mo></mover><munderover{a}><mo>∫</mo><mn>0</mn><mn>1</mn></munderover></math>",
    "<math><mtable{a}><mtr{a}><mtd{a}><mi>a</mi></mtd></mtr></mtable><mpadded{a}><mi>p</mi></mpadded><mphantom{a}><mi>q</mi></mphantom></math>",
];

fn answer_html(html: &str) -> String {
    pr(&format!("prompt: a\nanswer: |\n  {html}"))
}

#[test]
fn validator_accepts_every_allowed_element_with_lang_dir_title() {
    for html in HTML_CONTEXTS {
        assert_ok(&answer_html(&html.replace("{a}", "")));
        assert_ok(&answer_html(
            &html.replace("{a}", " lang=\"ja\" dir=\"rtl\" title=\"t\""),
        ));
        // The sanitizer keeps all of it.
        let with = html.replace("{a}", " lang=\"ja\"");
        let elements = html.matches("{a}").count();
        let kept = inza_html::to_html(&inza_html::parse(&with, false))
            .matches("lang=\"ja\"")
            .count();
        assert_eq!(kept, elements, "{with}");
    }
}

#[test]
fn validator_rejects_attributes_outside_the_allowlist_on_every_element() {
    for html in HTML_CONTEXTS {
        let first = html.find("{a}").unwrap();
        for (attr, code) in [
            (" class=\"c\"", ErrorCode::HtmlClassAttribute),
            (" id=\"i\"", ErrorCode::HtmlAttributeNotAllowed),
            (" onclick=\"x()\"", ErrorCode::HtmlAttributeNotAllowed),
        ] {
            let bad = format!("{}{attr}{}", &html[..first], &html[first + 3..]).replace("{a}", "");
            let p = assert_one_at(&answer_html(&bad), code, "answer");
            assert!(p.fix.is_some(), "{bad}: no fix");
        }
    }
    // Attributes valid on one element are invalid on another.
    let not_allowed = ErrorCode::HtmlAttributeNotAllowed;
    for (bad, code) in [
        ("<ul start=\"2\"><li>x</li></ul>", not_allowed),
        ("<ul reversed><li>x</li></ul>", not_allowed),
        ("<li type=\"a\">x</li>", not_allowed),
        ("<ol value=\"2\"><li>x</li></ol>", not_allowed),
        (
            "<table><tbody><tr colspan=\"2\"><td>x</td></tr></tbody></table>",
            not_allowed,
        ),
        (
            "<table scope=\"row\"><tbody><tr><td>x</td></tr></tbody></table>",
            not_allowed,
        ),
        ("<span data-language=\"rust\">x</span>", not_allowed),
        (
            "<math><mrow display=\"block\"><mi>x</mi></mrow></math>",
            not_allowed,
        ),
        ("<span mathvariant=\"bold\">x</span>", not_allowed),
        ("<math><mi href=\"https://a.b\">x</mi></math>", not_allowed),
        (
            "<div style=\"color: red\">x</div>",
            ErrorCode::HtmlStyleNotAllowed,
        ),
        (
            "<a style=\"color: red\">x</a>",
            ErrorCode::HtmlStyleNotAllowed,
        ),
        (
            "<code style=\"color: red\">x</code>",
            ErrorCode::HtmlStyleNotAllowed,
        ),
        (
            "<p><img src=\"assets/still.png\" alt=\"x\"></p>",
            ErrorCode::HtmlMediaElement,
        ),
    ] {
        assert_one_at(&answer_html(bad), code, "answer");
    }
}

#[test]
fn validator_and_sanitizer_agree_on_cloze_ids() {
    let text = "<p><span data-cloze=\"c2\" title=\"h\">a</span> <b><span data-cloze=\"x-私\">b</span></b></p><span data-cloze=\"c2\">c</span>";
    let p = read_package(&package(DECK, &cloze(text))).unwrap_or_else(|r| panic!("{r}"));
    let NoteBody::Cloze(c) = &p.notes().next().unwrap().body else {
        panic!()
    };
    let spans: Vec<String> = cloze_spans(&c.text).into_iter().map(|s| s.id).collect();
    assert_eq!(spans, ["c2", "x-私", "c2"]);
    assert_eq!(
        inza_html::cloze_ids(&inza_html::parse(text, true)),
        ["c2", "x-私"]
    );
    assert_eq!(p.notes().next().unwrap().variant_ids(), ["c2", "x-私"]);
}

/// IDs, tags, HTML, and numbers that YAML could read as something else read
/// back unchanged (the Text values are in `package.rs`).
#[test]
fn writer_keeps_risky_ids_tags_html_and_numbers() {
    let risky_ids = [
        "-x", "?x", "true", "19", "null", "~", "#x", "x#y", "@x", "a,b", "[x]", "x]", "'q", "\"dq",
        "*a", "&a", "!t", "|", ">", "%", "`", "...", "---", "-", "1e3", "0x1F", ".5", "+1", "y",
        "No", "x,",
    ];
    let risky_tags = [
        "a:b", "{x}", "x,y", "[a]", "a]", "x#", "#x", "-", "true", "12",
    ];
    let risky_html = [
        "  lead\nx",
        "x\n  indented",
        "line\n\nblank\n",
        "ends\n\n",
        "\nstarts",
        "a\r\nb",
        "tab\tin",
        "x \ny",
        "x\n \ny",
        "trailing space \n",
        "<b>x</b>\n",
        "\u{feff}bom",
        "a\u{2028}b",
        "# not comment\nx",
        "- dash\nx",
        "x: y\nz",
    ];
    let mut notes = Vec::new();
    for (i, id) in risky_ids.iter().enumerate() {
        notes.push(Note {
            id: format!("{id}{i}"),
            tags: risky_tags.iter().map(|t| format!("{t}{i}")).collect(),
            language: None,
            media: vec![],
            personal: None,
            body: NoteBody::PromptResponse(PromptResponse {
                prompt: vec![Part::html(risky_html[i % risky_html.len()])],
                answer: risky_html.iter().map(|h| Part::html(*h)).collect(),
                hint: None,
                typed: None,
                reverse: None,
            }),
        });
        notes.push(Note {
            id: (*id).to_string(),
            tags: vec![],
            language: None,
            media: vec![],
            personal: None,
            body: NoteBody::Occlusion(Occlusion {
                prompt: None,
                image: OcclusionImage {
                    src: "assets/still.png".into(),
                    alt: (*id).into(),
                },
                hide: Hide::All,
                extra: None,
                masks: vec![Mask {
                    id: (*id).into(),
                    answer: vec![Part::html("a")],
                    shapes: vec![
                        Shape::Rect {
                            x: -1e20,
                            y: 1e-7,
                            w: 3e20,
                            h: 1e300,
                        },
                        Shape::Polygon {
                            points: vec![[0.1, 0.2], [1e16, 0.0], [5e-324 + 3.0, 50.0]],
                        },
                    ],
                }],
            }),
        });
    }
    let text = write_note_file(&notes, &WriteOptions::default());
    let back = parse_note_file("notes/x.yaml", &text)
        .unwrap_or_else(|ps| panic!("{}\n{text}", Report { problems: ps }))
        .notes;
    assert_eq!(back, notes, "{text}");
}

// ---- Validator and sanitizer agree (§11 Validation) -------------------------

#[path = "../../html/tests/pieces/mod.rs"]
mod pieces;

/// The names of the start tags in markup the validator accepted, in
/// order, skipping quoted attribute values.
fn start_tags(html: &str) -> Vec<String> {
    let b = html.as_bytes();
    let mut names = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'<' && b.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
            let start = i + 1;
            i = start;
            while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'/' | b'>') {
                i += 1;
            }
            names.push(html[start..i].to_ascii_lowercase());
            let mut quote = None;
            while i < b.len() {
                match (quote, b[i]) {
                    (None, b'>') => break,
                    (None, q @ (b'"' | b'\'')) => quote = Some(q),
                    (Some(q), c) if c == q => quote = None,
                    _ => {}
                }
                i += 1;
            }
        }
        i += 1;
    }
    names
}

fn element_names(nodes: &[inza_html::Node], out: &mut Vec<String>) {
    for node in nodes {
        if let inza_html::Node::Element(el) = node {
            out.push(el.name.to_string());
            element_names(&el.children, out);
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    /// HTML the validator accepts in an answer passes the sanitizer
    /// unchanged: the browser builds it as written, no element goes, and
    /// the sanitized HTML parses back to the same tree.
    #[test]
    fn html_the_validator_accepts_is_kept_by_the_sanitizer(html in pieces::html_ish()) {
        let note = Note {
            id: "n1".into(),
            tags: vec![],
            language: None,
            media: vec![],
            personal: None,
            body: NoteBody::PromptResponse(PromptResponse {
                prompt: vec![Part::html("a")],
                answer: vec![Part::html(html.clone())],
                hint: None,
                typed: None,
                reverse: None,
            }),
        };
        if validate_note(&note, None).is_empty() {
            let parsed = inza_html::parse_checked(&html, false);
            proptest::prop_assert!(!parsed.parse_error && !parsed.too_deep, "{:?}", html);
            // A browser implies `tbody` in a table; nothing else is added.
            let mut kept = Vec::new();
            element_names(&parsed.nodes, &mut kept);
            kept.retain(|n| n != "tbody");
            let mut written = start_tags(&html);
            written.retain(|n| n != "tbody");
            proptest::prop_assert_eq!(&kept, &written, "{:?}", html);
            let out = inza_html::to_html(&parsed.nodes);
            proptest::prop_assert_eq!(inza_html::parse(&out, false), parsed.nodes, "{:?} -> {:?}", html, out);
        }
    }
}
