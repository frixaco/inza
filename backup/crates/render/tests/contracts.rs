//! The rendering rules of DECK_DESIGN §7, §8, and §11 "Rendering", checked
//! directly rather than by snapshot: what each side of each card shows, in
//! which area and order, and what is absent.

use inza_render::{
    Block, Card, ColorName, DiffKind, Field, Inline, MaskState, MediaPlacement, Note, RenderError,
    RenderOptions, Section, Side, Style, card_variants, compare_typed, expected_answer,
    render_card,
};
use serde_json::{Value, json};

fn note(v: Value) -> Note {
    serde_json::from_value(v).expect("note JSON")
}

fn render(n: &Note, variant: &str, side: Side) -> Card {
    render_card(n, variant, side, &RenderOptions::default()).unwrap()
}

fn audio(src: &str, side: &str) -> Value {
    json!({"kind": "audio", "src": src, "side": side})
}

/// `(field, collapsed)` of each content section of an area.
fn fields(sections: &[Section]) -> Vec<(Field, bool)> {
    sections
        .iter()
        .filter_map(|s| match s {
            Section::Content {
                field, collapsed, ..
            } => Some((*field, *collapsed)),
            _ => None,
        })
        .collect()
}

/// Every string in the card's JSON form, so a test can check that a value
/// is absent from the tree, not only hidden.
fn strings(card: &Card) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|v| walk(v, out)),
            Value::Object(o) => o.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&serde_json::to_value(card).unwrap(), &mut out);
    out
}

fn contains(card: &Card, needle: &str) -> bool {
    strings(card).iter().any(|s| s.contains(needle))
}

/// Visible text of an area, in order, with ruby bases and annotations.
fn text(sections: &[Section]) -> String {
    fn inlines(xs: &[Inline], out: &mut String) {
        for x in xs {
            match x {
                Inline::Text { text, .. } => out.push_str(text),
                Inline::ClozeHole { text, .. } => out.push_str(text),
                Inline::Input { .. } => out.push_str("[input]"),
                Inline::Ruby { base, annotation } => {
                    inlines(base, out);
                    out.push('(');
                    inlines(annotation, out);
                    out.push(')');
                }
                Inline::LineBreak => out.push('\n'),
                Inline::Math { .. } => out.push_str("[math]"),
            }
        }
    }
    fn blocks(bs: &[Block], out: &mut String) {
        for b in bs {
            match b {
                Block::Paragraph { inlines: i, .. }
                | Block::Heading { inlines: i, .. }
                | Block::CodeBlock { inlines: i, .. } => inlines(i, out),
                Block::Blockquote { blocks: b, .. } | Block::Div { blocks: b, .. } => {
                    blocks(b, out)
                }
                _ => {}
            }
            out.push('|');
        }
    }
    let mut out = String::new();
    for s in sections {
        if let Section::Content { parts, .. } = s {
            for p in parts {
                blocks(&p.blocks, &mut out);
            }
        }
    }
    out
}

/// Media keys of an area, in order.
fn media_keys(sections: &[Section]) -> Vec<String> {
    let mut out = Vec::new();
    for s in sections {
        if let Section::Content { parts, .. } = s {
            for p in parts {
                out.extend(p.media.iter().map(|m| m.key.clone()));
            }
        }
    }
    out
}

fn autoplay(card: &Card) -> Vec<&str> {
    card.autoplay.iter().map(|p| p.key.as_str()).collect()
}

// ---- prompt_response (§8) ---------------------------------------------------

fn full_pr() -> Note {
    note(json!({
        "language": "en",
        "media": [audio("n-both.mp3", "both"), audio("n-back.mp3", "back"), audio("n-front.mp3", "front")],
        "personal": "PERSONAL",
        "body": {
            "type": "prompt_response",
            "prompt": [{"html": "PROMPT", "media": [audio("p-both.mp3", "both"), audio("p-back.mp3", "back"), audio("p-front.mp3", "front")]}],
            "answer": [{"html": "ANSWER-1"}, {"html": "REV"}, {"html": "ANSWER-3", "media": [audio("a.mp3", "both")]}],
            "hint": [{"html": "HINT", "media": [audio("hint.mp3", "front")]}],
            "typed": "TYPED-ANSWER",
            "reverse": [{"html": "REV", "media": [audio("r-back.mp3", "back")]}]
        }
    }))
}

#[test]
fn forward_card_areas() {
    let n = full_pr();
    assert_eq!(card_variants(&n), ["", "reverse"]);
    let front = render(&n, "", Side::Front);
    // Front: prompt, then the hint, collapsed; then the typed input.
    assert_eq!(
        fields(&front.front),
        [(Field::Prompt, false), (Field::Hint, true)]
    );
    assert!(matches!(
        front.front.last(),
        Some(Section::TypedInput { slot: 0 })
    ));
    assert!(front.answer.is_empty() && front.personal.is_empty());
    for absent in ["ANSWER-1", "ANSWER-3", "PERSONAL", "REV", "TYPED-ANSWER"] {
        assert!(!contains(&front, absent), "{absent} on the front");
    }

    let back = render(&n, "", Side::Back);
    // Back: the front's prompt stays; the hint is a front-only field.
    assert_eq!(fields(&back.front), [(Field::Prompt, false)]);
    assert!(matches!(back.front.last(), Some(Section::TypedResults { slots }) if slots == &[0]));
    // The expected answer is the `typed` field, not the answer.
    assert_eq!(back.typed.len(), 1);
    assert_eq!(back.typed[0].expected.as_deref(), Some("TYPED-ANSWER"));
    assert_eq!(fields(&back.answer), [(Field::Answer, false)]);
    // On the forward card every answer part shows, also one equal to reverse.
    assert_eq!(text(&back.answer), "ANSWER-1|REV|ANSWER-3|");
    assert!(!contains(&back, "HINT"));
    // Personal is last on the back.
    assert_eq!(back.personal.len(), 1);
    assert_eq!(back.personal[0].key, "personal[0]");
}

#[test]
fn reverse_card_areas() {
    let n = full_pr();
    let front = render(&n, "reverse", Side::Front);
    // Front: only `reverse`. No prompt, hint, or typed input.
    assert_eq!(fields(&front.front), [(Field::Reverse, false)]);
    assert!(front.typed.is_empty());
    for absent in [
        "PROMPT",
        "HINT",
        "ANSWER-1",
        "ANSWER-3",
        "p-both.mp3",
        "hint.mp3",
    ] {
        assert!(!contains(&front, absent), "{absent} on the reverse front");
    }
    let back = render(&n, "reverse", Side::Back);
    // Back: reverse, then prompt, then answer.
    assert_eq!(fields(&back.front), [(Field::Reverse, false)]);
    assert_eq!(
        fields(&back.answer),
        [(Field::Prompt, false), (Field::Answer, false)]
    );
    // The answer part equal to a reverse part is not shown again.
    assert_eq!(text(&back.answer), "PROMPT|ANSWER-1|ANSWER-3|");
    assert!(back.typed.is_empty());
    assert!(
        !back
            .front
            .iter()
            .any(|s| matches!(s, Section::TypedResults { .. }))
    );
    // `prompt` shows only after the reveal here: its side-front media never.
    let keys = media_keys(&back.answer);
    assert_eq!(
        keys,
        [
            "prompt[0].media[0]",
            "prompt[0].media[1]",
            "answer[2].media[0]"
        ]
    );
    assert!(!contains(&back, "p-front.mp3"));
}

#[test]
fn reverse_dedup_compares_whole_parts_only() {
    // Only an answer part equal to a whole reverse part is left out; a part
    // that merely contains the reverse text, or differs in markup, stays.
    // A part that shows nothing has no node; keys keep their note index.
    let n = note(json!({"body": {
        "type": "prompt_response",
        "prompt": "p",
        "answer": [{"html": "<p> </p>"}, {"html": "dog"}, {"html": "a dog"}, {"html": "<b>dog</b>"}, {"html": "cat"}],
        "reverse": [{"html": "dog"}, {"html": "cat"}]
    }}));
    let back = render(&n, "reverse", Side::Back);
    assert_eq!(text(&back.answer), "p|a dog|dog|");
    let keys: Vec<String> = back
        .answer
        .iter()
        .filter_map(|s| match s {
            Section::Content {
                field: Field::Answer,
                parts,
                ..
            } => Some(parts.iter().map(|p| p.key.clone()).collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(keys, ["answer[2]", "answer[3]"]);
}

#[test]
fn media_side_filtering_per_side() {
    let n = full_pr();
    let front = render(&n, "", Side::Front);
    let back = render(&n, "", Side::Back);
    // Front: `both` and `front`; back: `both` and `back` (§7 table).
    assert_eq!(
        media_keys(&front.front),
        [
            "prompt[0].media[0]",
            "prompt[0].media[2]",
            "hint[0].media[0]"
        ]
    );
    assert_eq!(
        media_keys(&back.front),
        ["prompt[0].media[0]", "prompt[0].media[1]"]
    );
    let note_keys = |c: &Card| {
        c.note_media
            .iter()
            .map(|m| m.key.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(note_keys(&front), ["media[0]", "media[2]"]);
    assert_eq!(note_keys(&back), ["media[0]", "media[1]"]);
    assert!(
        front
            .note_media
            .iter()
            .all(|m| m.placement == MediaPlacement::NoteRow)
    );
}

#[test]
fn autoplay_order() {
    let n = full_pr();
    // Front: audio and video visible on the front, in content order: the
    // prompt, then note media. The collapsed hint does not play.
    let front = render(&n, "", Side::Front);
    assert_eq!(
        autoplay(&front),
        [
            "prompt[0].media[0]",
            "prompt[0].media[2]",
            "media[0]",
            "media[2]"
        ]
    );
    // Reveal: only what became visible, in content order: front area, note
    // row, answer area.
    let back = render(&n, "", Side::Back);
    assert_eq!(
        autoplay(&back),
        ["prompt[0].media[1]", "media[1]", "answer[2].media[0]"]
    );
    // Reverse card: the prompt is new on the back, so its `both` media plays
    // on the reveal there.
    let rback = render(&n, "reverse", Side::Back);
    assert_eq!(
        autoplay(&rback),
        [
            "reverse[0].media[0]",
            "media[1]",
            "prompt[0].media[0]",
            "prompt[0].media[1]",
            "answer[2].media[0]"
        ]
    );
    // Images never autoplay.
    let img = note(json!({"body": {"type": "prompt_response",
        "prompt": [{"html": "x", "media": [{"kind": "image", "src": "i.png", "alt": "i"}, {"kind": "video", "src": "v.mp4"}]}],
        "answer": "y"}}));
    assert_eq!(
        autoplay(&render(&img, "", Side::Front)),
        ["prompt[0].media[1]"]
    );
}

#[test]
fn media_placement() {
    let n = note(json!({
        "media": [{"kind": "image", "src": "note.png", "alt": "n"}],
        "body": {"type": "prompt_response",
        "prompt": [
            {"html": "word", "media": [
                {"kind": "audio", "src": "a.mp3"},
                {"kind": "image", "src": "i.png", "alt": "i"},
                {"kind": "video", "src": "v.mp4"}
            ]},
            {"media": [{"kind": "audio", "src": "solo.mp3"}, {"kind": "image", "src": "solo.png", "alt": "s"}]}
        ],
        "answer": "y"}}));
    let card = render(&n, "", Side::Front);
    let Section::Content { parts, .. } = &card.front[0] else {
        panic!()
    };
    let placements: Vec<Vec<MediaPlacement>> = parts
        .iter()
        .map(|p| p.media.iter().map(|m| m.placement).collect())
        .collect();
    assert_eq!(
        placements,
        [
            vec![
                MediaPlacement::BesideText,
                MediaPlacement::BelowText,
                MediaPlacement::BelowText
            ],
            vec![MediaPlacement::Standalone, MediaPlacement::Standalone],
        ]
    );
    // Linked media stays inside its part; a media-only part has no blocks.
    assert!(!parts[0].blocks.is_empty() && parts[1].blocks.is_empty());
    // Note-level media is its own row, not in any area.
    assert_eq!(card.note_media.len(), 1);
    assert_eq!(card.note_media[0].placement, MediaPlacement::NoteRow);
    assert_eq!(card.note_media[0].src, "note.png");
    assert!(!media_keys(&card.front).contains(&"media[0]".to_string()));
}

#[test]
fn part_language_is_inherited() {
    let n = note(json!({"language": "de", "body": {"type": "prompt_response",
        "prompt": [{"html": "a"}, {"html": "b", "language": "ja"}],
        "answer": "c"}}));
    let card = render(&n, "", Side::Front);
    let Section::Content { parts, .. } = &card.front[0] else {
        panic!()
    };
    let langs: Vec<Option<&str>> = parts.iter().map(|p| p.lang.as_deref()).collect();
    assert_eq!(langs, [Some("de"), Some("ja")]);
}

// ---- Typed answers (§8) -----------------------------------------------------

#[test]
fn typed_prompt_response() {
    let n = note(
        json!({"body": {"type": "prompt_response", "prompt": "table", "answer": "der Tisch", "typed": "Tisch"}}),
    );
    let front = render(&n, "", Side::Front);
    // The front never holds the expected answer.
    assert_eq!(front.typed.len(), 1);
    assert_eq!(front.typed[0].expected, None);
    assert!(!contains(&front, "Tisch"));
    let back = render(&n, "", Side::Back);
    // The expected answer is `typed`, not the answer field.
    assert_eq!(back.typed.len(), 1);
    assert_eq!(back.typed[0].expected.as_deref(), Some("Tisch"));
    // A learner setting turns typing off, on both sides.
    let off = RenderOptions {
        typed_answers: false,
    };
    let card = render_card(&n, "", Side::Front, &off).unwrap();
    assert!(card.typed.is_empty());
    assert!(
        !card
            .front
            .iter()
            .any(|s| matches!(s, Section::TypedInput { .. }))
    );
    let card = render_card(&n, "", Side::Back, &off).unwrap();
    assert!(card.typed.is_empty());
    assert!(
        !card
            .front
            .iter()
            .chain(card.answer.iter())
            .any(|s| matches!(s, Section::TypedInput { .. } | Section::TypedResults { .. }))
    );
}

#[test]
fn typed_cloze_has_one_input_per_hidden_occurrence() {
    let n = note(json!({"body": {"type": "cloze", "typed": true,
    "text": [
        {"html": "<span data-cloze=\"c1\" title=\"verb\"><b>mo</b>ves</span> and <span data-cloze=\"c2\">two</span>"},
        {"html": "<span data-cloze=\"c1\"><ruby>私<rp>(</rp><rt>わたし</rt><rp>)</rp></ruby>は</span>"}
    ]}}));
    let front = render(&n, "c1", Side::Front);
    assert_eq!(text(&front.front), "[input] and two|[input]|");
    let inputs: Vec<(u32, Option<String>, Option<String>)> = front
        .front
        .iter()
        .flat_map(|s| match s {
            Section::Content { parts, .. } => parts.clone(),
            _ => vec![],
        })
        .flat_map(|p| p.blocks)
        .flat_map(|b| match b {
            Block::Paragraph { inlines, .. } => inlines,
            _ => vec![],
        })
        .filter_map(|i| match i {
            Inline::Input {
                slot,
                cloze,
                placeholder,
            } => Some((slot, cloze, placeholder)),
            _ => None,
        })
        .collect();
    let c1 = Some("c1".to_string());
    assert_eq!(
        inputs,
        [(0, c1.clone(), Some("verb".into())), (1, c1, None)]
    );
    assert!(front.typed.iter().all(|t| t.expected.is_none()));
    for absent in ["moves", "私", "わたし"] {
        assert!(!contains(&front, absent), "{absent} on the front");
    }
    // Back: expected answers without tags, without rt and rp content.
    let back = render(&n, "c1", Side::Back);
    let expected: Vec<Option<&str>> = back.typed.iter().map(|t| t.expected.as_deref()).collect();
    assert_eq!(expected, [Some("moves"), Some("私は")]);
    assert!(matches!(back.front.last(), Some(Section::TypedResults { slots }) if slots == &[0, 1]));
    // The back shows the answers where the inputs were.
    assert_eq!(text(&back.front), "moves and two|私(わたし)は|");
    // The other card asks only for c2.
    let c2 = render(&n, "c2", Side::Front);
    assert_eq!(c2.typed.len(), 1);
    assert_eq!(text(&c2.front), "moves and [input]|私(わたし)は|");
}

#[test]
fn expected_answer_and_comparison() {
    // No tags, no rt/rp content, whitespace collapsed.
    assert_eq!(expected_answer("<i>a</i>&amp;<b>b</b>"), "a&b");
    assert_eq!(
        expected_answer("<ruby>東<rt>とう</rt>京<rt>きょう</rt></ruby>"),
        "東京"
    );
    assert_eq!(expected_answer("one<br>two"), "one two");
    // Compared trimmed (any Unicode whitespace) and in NFC on both sides.
    let c = compare_typed("\u{3000}\tder Tisch\n", " der Tisch\u{a0}");
    assert!(c.correct, "{c:?}");
    // Only whitespace typed against an empty expected answer is correct.
    assert!(compare_typed(" ", "").correct);
    assert!(compare_typed("\u{212B}", "\u{C5}").correct); // Å sign vs Å
    assert!(compare_typed("A\u{30A}", "\u{212B}").correct);
    assert!(compare_typed("\u{1100}\u{1161}", "\u{AC00}").correct); // 가
    // Inner whitespace and case are not ignored.
    assert!(!compare_typed("derTisch", "der Tisch").correct);
    assert!(!compare_typed("der  Tisch", "der Tisch").correct);
    assert!(!compare_typed("Der Tisch", "der Tisch").correct);
    // The segments rebuild both texts.
    let c = compare_typed("dre Tisch", "der Tisch");
    let typed: String = c
        .segments
        .iter()
        .filter(|s| s.kind != DiffKind::Missing)
        .map(|s| s.text.as_str())
        .collect();
    let want: String = c
        .segments
        .iter()
        .filter(|s| s.kind != DiffKind::Extra)
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!((typed.as_str(), want.as_str()), ("dre Tisch", "der Tisch"));
}

// ---- Cloze (§8, §11 Rendering) ----------------------------------------------

#[test]
fn cloze_front_and_back() {
    let n = note(json!({
        "personal": "MINE",
        "body": {"type": "cloze",
        "text": [
            {"html": "A <span data-cloze=\"c2\" title=\"city\">PARIS</span> B <span data-cloze=\"c1\">ONE</span> C <span data-cloze=\"c1\" title=\"  \">UNO</span>"},
            {"html": "<p>Then <span data-cloze=\"c1\" title=\"h2\">EINS</span>.</p>"}
        ],
        "extra": "EXTRA"}}));
    // Cards in order of first appearance, not sorted.
    assert_eq!(card_variants(&n), ["c2", "c1"]);
    let front = render(&n, "c1", Side::Front);
    // Every occurrence of the card's ID is a hole; `[…]` or `[hint]`; a
    // blank title is no hint. Other clozes show their answers.
    assert_eq!(text(&front.front), "A PARIS B […] C […]|Then [h2].|");
    for absent in ["ONE", "UNO", "EINS", "EXTRA", "MINE"] {
        assert!(!contains(&front, absent), "{absent} on the front");
    }
    // A shown cloze answer keeps no hint: its title is not a tooltip.
    assert!(!contains(&front, "city"));
    assert!(front.answer.is_empty());
    let front2 = render(&n, "c2", Side::Front);
    assert_eq!(text(&front2.front), "A [city] B ONE C UNO|Then EINS.|");
    assert!(!contains(&front2, "PARIS"));
    // Back: every answer shown, then extra, then personal.
    let back = render(&n, "c1", Side::Back);
    assert_eq!(text(&back.front), "A PARIS B ONE C UNO|Then EINS.|");
    assert_eq!(fields(&back.answer), [(Field::Extra, false)]);
    assert_eq!(back.personal.len(), 1);
    // The hint is not a tooltip on the back.
    assert!(!contains(&back, "city") && !contains(&back, "h2"));
}

#[test]
fn hidden_answers_leave_no_trace() {
    // Markup and attributes inside the hidden answer go with it.
    let n = note(json!({"body": {"type": "cloze", "text":
        "x <span data-cloze=\"c1\"><a href=\"https://secret.example\" title=\"T-SECRET\" lang=\"fr\">S1</a><code data-language=\"rust\">S2</code><math><mi>S3</mi></math><span style=\"color: red\">S4</span></span> y"}}));
    let front = render(&n, "c1", Side::Front);
    for absent in ["secret.example", "T-SECRET", "S1", "S2", "S3", "S4", "rust"] {
        assert!(!contains(&front, absent), "{absent} on the front");
    }
    let back = render(&n, "c1", Side::Back);
    for present in ["secret.example", "S1", "S2", "S3", "S4"] {
        assert!(contains(&back, present), "{present} not on the back");
    }
}

#[test]
fn cloze_spans_are_plain_outside_cloze_text() {
    // `data-cloze` outside `text` is not a cloze: nothing is hidden there.
    let n = note(json!({"body": {"type": "cloze",
        "text": "<span data-cloze=\"c1\">a</span>",
        "extra": "<span data-cloze=\"c1\">EXTRA-ANSWER</span>"}}));
    assert_eq!(card_variants(&n), ["c1"]);
    let back = render(&n, "c1", Side::Back);
    assert_eq!(text(&back.answer), "EXTRA-ANSWER|");
    let pr = note(json!({"body": {"type": "prompt_response",
        "prompt": "<span data-cloze=\"c1\">VISIBLE</span>", "answer": "a"}}));
    assert_eq!(text(&render(&pr, "", Side::Front).front), "VISIBLE|");
}

#[test]
fn cloze_hint_is_trimmed() {
    let n = note(json!({"body": {"type": "cloze",
        "text": "<span data-cloze=\"c1\" title=\" city \">Paris</span>"}}));
    let holes: Vec<(String, Option<String>)> = inlines(&render(&n, "c1", Side::Front).front)
        .into_iter()
        .filter_map(|i| match i {
            Inline::ClozeHole { text, hint, .. } => Some((text, hint)),
            _ => None,
        })
        .collect();
    assert_eq!(holes, [("[city]".to_string(), Some("city".to_string()))]);
}

// ---- Content and inline markup (§4, §6) ---------------------------------------

/// The inlines of every paragraph of an area, in order.
fn inlines(sections: &[Section]) -> Vec<Inline> {
    sections
        .iter()
        .flat_map(|s| match s {
            Section::Content { parts, .. } => parts.clone(),
            _ => vec![],
        })
        .flat_map(|p| p.blocks)
        .flat_map(|b| match b {
            Block::Paragraph { inlines, .. } => inlines,
            _ => vec![],
        })
        .collect()
}

/// The style of the text run `needle` on the front of a one-prompt note.
fn style_of(prompt: Value, needle: &str) -> Style {
    let n = note(json!({"body": {"type": "prompt_response", "prompt": prompt, "answer": "a"}}));
    inlines(&render(&n, "", Side::Front).front)
        .into_iter()
        .find_map(|i| match i {
            Inline::Text { text, style } if text == needle => Some(style),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no text run {needle:?}"))
}

#[test]
fn colors() {
    let s = style_of(json!("<span style=\"color: blue\">der</span> Tisch"), "der");
    assert_eq!((s.color, s.background), (Some(ColorName::Blue), None));
    let s = style_of(
        json!("<mark style=\"background-color: green\">x</mark>"),
        "x",
    );
    assert!(s.mark);
    assert_eq!((s.color, s.background), (None, Some(ColorName::Green)));
    // A plain `mark` uses the default highlight.
    let s = style_of(json!("<mark>x</mark>"), "x");
    assert!(s.mark);
    assert_eq!(s.background, None);
}

#[test]
fn links_keep_only_allowed_urls() {
    // The text of a link with a disallowed URL stays, without the link.
    for url in [
        "javascript:alert(1)",
        "mailto:",
        "https:///etc",
        "/relative",
    ] {
        assert_eq!(
            style_of(json!(format!("<a href=\"{url}\">js</a>")), "js").link,
            None,
            "{url}"
        );
    }
    for url in ["https://example.com/a", "mailto:a@example.com"] {
        assert_eq!(
            style_of(json!(format!("<a href=\"{url}\">l</a>")), "l")
                .link
                .as_deref(),
            Some(url)
        );
    }
}

#[test]
fn content_string_is_one_part() {
    let short = note(json!({"body": {"type": "prompt_response", "prompt": "X", "answer": "Y"}}));
    let long = note(json!({"body": {"type": "prompt_response",
        "prompt": [{"html": "X"}], "answer": [{"html": "Y"}]}}));
    assert_eq!(short, long);
    for side in [Side::Front, Side::Back] {
        assert_eq!(render(&short, "", side), render(&long, "", side));
    }
}

#[test]
fn inline_lang_overrides_the_part_language() {
    let n = note(json!({"body": {"type": "prompt_response",
        "prompt": [{"html": "<span lang=\"ja\">私</span>", "language": "en"}], "answer": "a"}}));
    let card = render(&n, "", Side::Front);
    let Section::Content { parts, .. } = &card.front[0] else {
        panic!()
    };
    assert_eq!(parts[0].lang.as_deref(), Some("en"));
    let s = style_of(
        json!([{"html": "<span lang=\"ja\">私</span>", "language": "en"}]),
        "私",
    );
    assert_eq!(s.lang.as_deref(), Some("ja"));
}

#[test]
fn unknown_variant_is_an_error() {
    let cloze =
        note(json!({"body": {"type": "cloze", "text": "<span data-cloze=\"c1\">a</span>"}}));
    let occ = occlusion("all");
    for (n, variant) in [(&cloze, ""), (&cloze, "c9"), (&occ, "")] {
        for side in [Side::Front, Side::Back] {
            assert_eq!(
                render_card(n, variant, side, &RenderOptions::default()),
                Err(RenderError::UnknownVariant {
                    variant: variant.to_string()
                })
            );
        }
    }
}

// ---- Occlusion (§8) ---------------------------------------------------------

fn occlusion(hide: &str) -> Note {
    note(json!({"body": {"type": "occlusion", "hide": hide,
        "prompt": "PROMPT",
        "image": {"src": "knee.png", "alt": "Knee", "width": 400, "height": 300},
        "masks": [
            {"id": "acl", "answer": [{"html": "ACL-ANSWER", "media": [audio("acl.mp3", "both")]}], "shapes": [{"kind": "rect", "x": 1, "y": 1, "w": 5, "h": 5}]},
            {"id": "pcl", "answer": "PCL-ANSWER", "shapes": [{"kind": "ellipse", "x": 1, "y": 1, "w": 5, "h": 5}]},
            {"id": "mcl", "answer": "MCL-ANSWER", "shapes": [{"kind": "polygon", "points": [{"x": 0, "y": 0}, {"x": 9, "y": 0}, {"x": 0, "y": 9}]}]}
        ],
        "extra": "EXTRA"}}))
}

fn mask_states(card: &Card) -> Vec<(String, MaskState, bool)> {
    card.front
        .iter()
        .find_map(|s| match s {
            Section::Occlusion { occlusion } => Some(
                occlusion
                    .masks
                    .iter()
                    .map(|m| (m.id.clone(), m.state, m.active))
                    .collect(),
            ),
            _ => None,
        })
        .expect("occlusion section")
}

#[test]
fn occlusion_hide_all_and_one() {
    use MaskState::*;
    let s = |id: &str, st: MaskState, active: bool| (id.to_string(), st, active);
    let all = occlusion("all");
    assert_eq!(card_variants(&all), ["acl", "pcl", "mcl"]);
    assert_eq!(
        mask_states(&render(&all, "pcl", Side::Front)),
        [
            s("acl", Covered, false),
            s("pcl", Active, true),
            s("mcl", Covered, false)
        ]
    );
    assert_eq!(
        mask_states(&render(&all, "pcl", Side::Back)),
        [
            s("acl", Covered, false),
            s("pcl", Uncovered, true),
            s("mcl", Covered, false)
        ]
    );
    let one = occlusion("one");
    assert_eq!(
        mask_states(&render(&one, "pcl", Side::Front)),
        [
            s("acl", Uncovered, false),
            s("pcl", Active, true),
            s("mcl", Uncovered, false)
        ]
    );
    assert_eq!(
        mask_states(&render(&one, "pcl", Side::Back)),
        [
            s("acl", Uncovered, false),
            s("pcl", Uncovered, true),
            s("mcl", Uncovered, false)
        ]
    );
}

#[test]
fn occlusion_answers_only_for_the_active_mask_after_the_reveal() {
    let n = occlusion("all");
    let front = render(&n, "acl", Side::Front);
    assert_eq!(fields(&front.front), [(Field::Prompt, false)]);
    for absent in ["ACL-ANSWER", "PCL-ANSWER", "MCL-ANSWER", "EXTRA", "acl.mp3"] {
        assert!(!contains(&front, absent), "{absent} on the front");
    }
    let back = render(&n, "acl", Side::Back);
    assert_eq!(fields(&back.front), [(Field::Prompt, false)]);
    assert_eq!(
        fields(&back.answer),
        [(Field::MaskAnswer, false), (Field::Extra, false)]
    );
    assert_eq!(text(&back.answer), "ACL-ANSWER|EXTRA|");
    // Mask media plays on its own card's reveal only.
    assert_eq!(autoplay(&back), ["masks[acl].answer[0].media[0]"]);
    let other = render(&n, "pcl", Side::Back);
    assert_eq!(text(&other.answer), "PCL-ANSWER|EXTRA|");
    assert!(!contains(&other, "ACL-ANSWER") && !contains(&other, "acl.mp3"));
    assert!(other.autoplay.is_empty());
}

// ---- Properties -------------------------------------------------------------

use inza_render::{Cloze, Content, NoteBody, Part, PromptResponse};
use proptest::prelude::*;

/// A cloze answer around a unique marker `QZ<n>QZ`, in a few shapes.
const ANSWER_SHAPES: &[&str] = &[
    "{m}",
    "<b>{m}</b> and more",
    "<ruby>{m}<rt>reading</rt></ruby>",
    "<ruby>私<rt>{m}</rt></ruby>",
    "<math><mi>{m}</mi></math>",
    "<code>{m}</code>",
    "<a href=\"https://e.example/{m}\" title=\"t{m}\">link</a>",
    "<span style=\"color: red\"><i>{m}</i></span>",
    "x<br>{m}",
];

/// Markup around a run of segments.
const WRAPPERS: &[(&str, &str)] = &[
    ("", ""),
    ("<p>", "</p>"),
    ("<b>", "</b>"),
    ("<ul><li>", "</li></ul>"),
    ("<table><tr><td>", "</td></tr></table>"),
    ("<blockquote>", "</blockquote>"),
    ("<pre>", "</pre>"),
    ("<h2>", "</h2>"),
];

#[derive(Debug, Clone)]
enum Seg {
    Text(String),
    Cloze {
        id: u8,
        hint: Option<String>,
        shape: usize,
    },
}

fn cloze_text() -> impl Strategy<Value = Vec<(usize, Vec<Seg>)>> {
    let seg = prop_oneof![
        "[a-z ]{0,6}".prop_map(Seg::Text),
        (
            0u8..3,
            proptest::option::of("[a-z]{1,4}"),
            0..ANSWER_SHAPES.len()
        )
            .prop_map(|(id, hint, shape)| Seg::Cloze { id, hint, shape }),
    ];
    prop::collection::vec((0..WRAPPERS.len(), prop::collection::vec(seg, 1..6)), 1..4)
}

/// The note, and the marker of each cloze occurrence with its ID.
fn cloze_note(parts: &[(usize, Vec<Seg>)], typed: bool) -> (Note, Vec<(String, String)>) {
    let mut markers = Vec::new();
    let mut out = Vec::new();
    for (wrapper, segs) in parts {
        let (open, close) = WRAPPERS[*wrapper];
        let mut html = open.to_string();
        for seg in segs {
            match seg {
                Seg::Text(t) => html.push_str(t),
                Seg::Cloze { id, hint, shape } => {
                    let marker = format!("QZ{}QZ", markers.len());
                    let id = format!("c{id}");
                    html.push_str(&format!("<span data-cloze=\"{id}\""));
                    if let Some(h) = hint {
                        html.push_str(&format!(" title=\"{h}\""));
                    }
                    html.push('>');
                    html.push_str(&ANSWER_SHAPES[*shape].replace("{m}", &marker));
                    html.push_str("</span>");
                    markers.push((id, marker));
                }
            }
        }
        html.push_str(close);
        out.push(Part {
            html: Some(html),
            ..Part::default()
        });
    }
    let note = Note {
        language: None,
        media: Vec::new(),
        personal: None,
        body: NoteBody::Cloze(Cloze {
            text: Content { parts: out },
            extra: None,
            typed,
        }),
    };
    (note, markers)
}

const HTML_PIECES: &[&str] = &[
    "<p>",
    "</p>",
    "<b>",
    "</b>",
    "<span>",
    "</span>",
    "<ruby>",
    "<rt>",
    "<rp>",
    "</ruby>",
    "<table>",
    "<tr>",
    "<td colspan=\"1000\" rowspan=\"0\">",
    "</table>",
    "<ul>",
    "<li>",
    "<ol reversed start=\"-3\" type=\"i\">",
    "<li value=\"9223372036854775807\">",
    "</ol>",
    "<dl>",
    "<dt>",
    "<dd>",
    "<pre>",
    "</pre>",
    "<code data-language=\"rust\">",
    "</code>",
    "<math>",
    "<mi>",
    "<mfrac>",
    "</math>",
    "<br>",
    "<hr>",
    "<h1>",
    "<blockquote>",
    "<div>",
    "<span data-cloze=\"c1\">",
    "<a href=\"https://x.y\">",
    "&amp;",
    "&#13;",
    "\n",
    " ",
    "x",
    "私",
    "<script>",
    "<x>",
    "<!--",
    "<svg>",
];

fn html_ish() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            4 => prop::sample::select(HTML_PIECES).prop_map(str::to_string),
            1 => "[a-z<>/=\"' &;#\n]{0,6}",
        ],
        0..24,
    )
    .prop_map(|pieces| pieces.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// DECK_DESIGN §11: a hidden cloze answer is absent from the front of
    /// its card; other clozes show their answers; the back shows them all.
    #[test]
    fn cloze_answers_are_absent_only_on_their_front(parts in cloze_text(), typed: bool, typing: bool) {
        let (n, markers) = cloze_note(&parts, typed);
        let options = RenderOptions { typed_answers: typing };
        for variant in card_variants(&n) {
            let front = render_card(&n, &variant, Side::Front, &options).unwrap();
            let back = render_card(&n, &variant, Side::Back, &options).unwrap();
            for (id, marker) in &markers {
                prop_assert_eq!(contains(&front, marker), *id != variant, "{} of {} on the front of {}", marker, id, variant);
                prop_assert!(contains(&back, marker), "{} missing on the back", marker);
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Any HTML in any field of a note renders, the card reads back from
    /// JSON unchanged, and the front holds no answer.
    #[test]
    fn any_note_renders(prompt in html_ish(), answer in html_ish(), hint in html_ish(), typed in proptest::option::of(html_ish()), reverse in proptest::option::of(html_ish()), text in html_ish()) {
        let pr = Note {
            language: Some("ja".into()),
            media: Vec::new(),
            personal: Some(Content::html(hint.clone())),
            body: NoteBody::PromptResponse(PromptResponse {
                prompt: Content::html(prompt),
                answer: Content::html(answer.clone()),
                hint: Some(Content::html(hint)),
                typed,
                reverse: reverse.map(Content::html),
            }),
        };
        let cloze = Note {
            language: None,
            media: Vec::new(),
            personal: None,
            body: NoteBody::Cloze(Cloze {
                text: Content::html(text),
                extra: Some(Content::html(answer)),
                typed: true,
            }),
        };
        for n in [pr, cloze] {
            for variant in card_variants(&n) {
                for typed_answers in [true, false] {
                    for side in [Side::Front, Side::Back] {
                        let card = render_card(&n, &variant, side, &RenderOptions { typed_answers }).unwrap();
                        let json = serde_json::to_string(&card).unwrap();
                        let back: Card = serde_json::from_str(&json).unwrap();
                        prop_assert_eq!(&back, &card);
                        if side == Side::Front {
                            prop_assert!(card.answer.is_empty() && card.personal.is_empty());
                            prop_assert!(card.typed.iter().all(|t| t.expected.is_none()));
                        }
                    }
                }
            }
        }
    }
}
