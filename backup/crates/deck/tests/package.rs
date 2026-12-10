//! Whole-package tests: the §13 example, the starter deck, round-trips,
//! ZIP layout, load order, cards, and hashes.

use std::path::Path;

use inza_deck::*;

fn fixture() -> Files {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kaishi");
    load_path(dir).expect("fixture loads")
}

fn card(deck: &str, note: &str, variant: &str) -> CardId {
    CardId {
        deck_id: deck.into(),
        note_id: note.into(),
        variant_id: variant.into(),
    }
}

#[test]
fn complete_example_is_valid() {
    let files = fixture();
    let p = match read_package(&files) {
        Ok(p) => p,
        Err(r) => panic!("§13 example must validate:\n{r}"),
    };
    assert_eq!(p.manifest.id, "example/kaishi");
    assert_eq!(p.manifest.format_version, 1);
    assert_eq!(p.manifest.language.as_deref(), Some("en"));
    let ids: Vec<&str> = p.notes().map(|n| n.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "oxygen",
            "kaishi-0002-私",
            "wa-topic",
            "de-tisch",
            "rust-move",
            "rust-borrow-scope"
        ]
    );

    let d = "example/kaishi";
    assert_eq!(
        p.cards(),
        vec![
            card(d, "oxygen", ""),
            card(d, "kaishi-0002-私", ""),
            card(d, "kaishi-0002-私", "reverse"),
            card(d, "wa-topic", "c1"),
            card(d, "de-tisch", ""),
            card(d, "rust-move", "c1"),
            card(d, "rust-borrow-scope", ""),
        ]
    );

    // Short form normalises to one part.
    let oxygen = p.notes().next().unwrap();
    let NoteBody::PromptResponse(pr) = &oxygen.body else {
        panic!()
    };
    assert_eq!(pr.prompt, vec![Part::html("Symbol for oxygen?")]);

    // Parts, linked media, and side.
    let watashi = p.notes().nth(1).unwrap();
    assert_eq!(watashi.tags, ["jlpt/n5", "pronoun"]);
    let NoteBody::PromptResponse(pr) = &watashi.body else {
        panic!()
    };
    assert_eq!(pr.prompt[0].media[0].side, Side::Back);
    assert_eq!(pr.answer.len(), 5);
    assert_eq!(pr.answer[2].media[1].kind, MediaKind::Image);
    assert_eq!(pr.answer[2].media[0].side, Side::Both);

    let rust_move = p.notes().nth(4).unwrap();
    let NoteBody::Cloze(c) = &rust_move.body else {
        panic!()
    };
    assert!(c.typed);
    let spans = cloze_spans(&c.text);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].hint.as_deref(), Some("verb"));
    assert_eq!(spans[0].answer_text, "moves");

    let de = p.notes().nth(3).unwrap();
    let NoteBody::PromptResponse(pr) = &de.body else {
        panic!()
    };
    assert_eq!(pr.typed.as_deref(), Some("der Tisch"));
}

#[test]
fn ruby_text_is_left_out_of_typed_answers() {
    let spans = cloze_spans(&vec![Part::html(
        "<span data-cloze=\"c1\"><ruby>私<rp>(</rp><rt>わたし</rt><rp>)</rp></ruby>は</span> and <span data-cloze=\"c2\">a &amp; b</span>",
    )]);
    assert_eq!(spans[0].answer_text, "私は");
    assert_eq!(spans[1].answer_text, "a & b");
    assert_eq!(spans[1].answer_html, "a &amp; b");
}

#[test]
fn starter_deck_is_valid_and_has_each_note_type() {
    let files = starter_deck("me/first-deck", "My: first deck");
    let p = read_package(&files).unwrap_or_else(|r| panic!("{r}"));
    assert_eq!(p.manifest.id, "me/first-deck");
    assert_eq!(p.manifest.title, "My: first deck");
    let types: Vec<NoteType> = p.notes().map(Note::note_type).collect();
    assert_eq!(
        types,
        [
            NoteType::PromptResponse,
            NoteType::Cloze,
            NoteType::Occlusion
        ]
    );
    let variants: Vec<String> = p.cards().into_iter().map(|c| c.variant_id).collect();
    assert_eq!(
        variants,
        ["", "reverse", "c1", "circle", "square", "triangle"]
    );
}

#[test]
fn help_topics_exist_and_are_reachable() {
    for name in [
        "cloze",
        "occlusion",
        "html",
        "media",
        "tags",
        "ids",
        "color",
        "yaml",
        "deck",
        "notes",
        "content",
    ] {
        let t = help_topic(name).unwrap_or_else(|| panic!("topic {name}"));
        assert!(!t.text.trim().is_empty() && !t.summary.is_empty());
    }
    assert_eq!(help_topic("STYLE").map(|t| t.name), Some("color"));
    assert!(help_topic("nonsense").is_none());
    let mut names: Vec<&str> = help_topics()
        .iter()
        .flat_map(|t| std::iter::once(t.name).chain(t.aliases.iter().copied()))
        .collect();
    let n = names.len();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), n, "topic names and aliases are unique");
}

/// Every YAML example in the help texts that is a complete note list must
/// validate, so help never teaches invalid syntax.
#[test]
fn help_note_examples_are_valid() {
    for t in help_topics() {
        let lines: Vec<&str> = t.text.lines().collect();
        if let Some(first) = lines
            .iter()
            .position(|l| l.trim_start().starts_with("- id: "))
        {
            let indent = lines[first].len() - lines[first].trim_start().len();
            let mut yaml = Vec::new();
            for (i, l) in lines[first..].iter().enumerate() {
                let ind = l.len() - l.trim_start().len();
                if i > 0 && !l.trim().is_empty() && ind <= indent {
                    break;
                }
                let l = if l.len() >= indent {
                    &l[indent..]
                } else {
                    l.trim_start()
                };
                yaml.push(format!("  {l}"));
            }
            let text = format!("notes:\n{}\n", yaml.join("\n"));
            match parse_note_file("notes/help.yaml", &text) {
                Ok(f) => assert_eq!(f.notes.len(), 1, "{}", t.name),
                Err(ps) => panic!(
                    "help topic {} example is invalid:\n{}\n{}",
                    t.name,
                    text,
                    Report { problems: ps }
                ),
            }
        }
    }
}

#[test]
fn round_trip_keeps_model_and_ids() {
    for files in [fixture(), starter_deck("me/x", "X")] {
        let p = read_package(&files).unwrap();
        let written = write_package(&p, &WriteOptions::default());
        let again = read_package(&written).unwrap_or_else(|r| {
            let text = String::from_utf8_lossy(&written[&p.note_files[0].path]).to_string();
            panic!("written package must re-validate:\n{r}\n{text}")
        });
        assert_eq!(again, p);
        assert_eq!(again.cards(), p.cards());
        // Writing is stable. (The ZIP round trip is in contracts.rs.)
        assert_eq!(write_package(&again, &WriteOptions::default()), written);
    }
}

#[test]
fn writer_quotes_risky_strings() {
    let risky = [
        "19",
        "true",
        "null",
        "~",
        "1e3",
        "0x1F",
        "- dash",
        "a: b",
        "#hash",
        "trailing:",
        " lead",
        "trail ",
        "'q'",
        "\"dq\"",
        "{x}",
        "[x]",
        "&a",
        "*a",
        "!t",
        "|",
        ">",
        "%",
        "@",
        "`",
        "multi\nline\n",
        "multi\nline",
        "\ttab",
        "a #b",
        "line\n\nwith blank\n",
        "  indented\nnext",
        "ends with\n\n",
        "ctrl\u{7}",
        "...",
        "---",
        "?",
        "- ",
        "私は",
        "<b>x</b>",
    ];
    let notes: Vec<Note> = risky
        .iter()
        .enumerate()
        .map(|(i, s)| Note {
            id: format!("n{i}"),
            tags: vec![],
            language: None,
            media: vec![],
            personal: None,
            body: NoteBody::PromptResponse(PromptResponse {
                prompt: vec![Part::html("p")],
                answer: vec![Part {
                    html: None,
                    label: Some((*s).into()),
                    language: None,
                    media: vec![Media {
                        kind: MediaKind::Audio,
                        src: "assets/a.mp3".into(),
                        alt: None,
                        label: Some((*s).into()),
                        side: Side::Back,
                    }],
                }],
                hint: None,
                typed: Some((*s).into()),
                reverse: None,
            }),
        })
        .collect();
    let text = write_note_file(
        &notes,
        &WriteOptions {
            include_personal: true,
        },
    );
    // Text fields are not parsed as HTML, so every string must read back
    // exactly.
    let back = parse_note_file("notes/x.yaml", &text)
        .unwrap_or_else(|ps| panic!("{text}\n{}", Report { problems: ps }))
        .notes;
    assert_eq!(back, notes);
}

#[test]
fn personal_is_exported_only_when_asked() {
    let mut p = read_package(&fixture()).unwrap();
    p.note_files[0].notes[0].personal = Some(vec![Part::html("My mnemonic")]);
    let without = write_package(&p, &WriteOptions::default());
    let with = write_package(
        &p,
        &WriteOptions {
            include_personal: true,
        },
    );
    let file = &p.note_files[0].path;
    assert!(!String::from_utf8_lossy(&without[file]).contains("My mnemonic"));
    assert!(String::from_utf8_lossy(&with[file]).contains("personal: My mnemonic"));
    assert_eq!(read_package(&with).unwrap(), p);
}

/// DECK §1: `notes/` holds one or more `.yaml` files, so a package
/// without one is missing a required file (§11 Validation). An empty list
/// in one file is a valid deck with no notes.
#[test]
fn a_package_needs_a_note_file() {
    let deck = b"format: open-deck\nid: me/empty\ntitle: Empty\n".to_vec();
    let mut files = Files::new();
    files.insert("deck.yaml".into(), deck.clone());
    // A hidden file is not a note file.
    files.insert("notes/.DS_Store".into(), vec![0]);
    let r = check_package(&files);
    assert_eq!(r.problems.len(), 1, "{r}");
    let p = &r.problems[0];
    assert_eq!(p.code, ErrorCode::PackageNoNoteFile);
    // The folder is named, not a note file that does not exist.
    assert_eq!(p.file.as_deref(), Some("notes/"));
    assert!(p.message.contains("`notes/notes.yaml`"), "{p}");
    assert_eq!(p.fix.as_deref(), Some("notes: []"));
    files.insert("notes/notes.yaml".into(), b"notes: []\n".to_vec());
    let pkg = read_package(&files).unwrap();
    assert!(pkg.note_files[0].notes.is_empty());
    // The model check agrees.
    let mut none = pkg.clone();
    none.note_files.clear();
    assert_eq!(
        validate_package(&none).problems[0].code,
        ErrorCode::PackageNoNoteFile
    );
    assert!(validate_package(&pkg).is_ok());
}

#[test]
fn zip_root_or_one_top_level_directory() {
    let files = fixture();
    let mut nested = Files::new();
    for (k, v) in &files {
        nested.insert(format!("kaishi/{k}"), v.clone());
    }
    nested.insert("__MACOSX/kaishi/._deck.yaml".into(), vec![0, 1]);
    nested.insert(".DS_Store".into(), vec![0]);
    let zip = files_to_zip(&nested);
    let p = read_package(&files_from_zip(&zip).unwrap()).unwrap();
    assert_eq!(p.manifest.id, "example/kaishi");

    // Two top-level directories: invalid.
    let mut two = nested.clone();
    two.insert("other/deck.yaml".into(), b"x".to_vec());
    let r = check_package(&two);
    assert_eq!(r.problems[0].code, ErrorCode::PackageMissingDeckYaml);

    let r = check_package(&Files::new());
    assert_eq!(r.problems[0].code, ErrorCode::PackageMissingDeckYaml);
    assert_eq!(
        files_from_zip(b"not a zip").unwrap_err().problems[0].code,
        ErrorCode::PackageZipInvalid
    );
    let mut evil = files.clone();
    evil.insert("../evil.txt".into(), b"x".to_vec());
    let r = files_from_zip(&files_to_zip(&evil)).unwrap_err();
    assert_eq!(r.problems[0].code, ErrorCode::PackageZipLayout);
    // An entry with no name (which claims to be larger than any file) is
    // a broken archive, not a file named ``.
    let mut unnamed = files.clone();
    unnamed.insert(String::new(), b"x".to_vec());
    let r = files_from_zip(&files_to_zip(&unnamed)).unwrap_err();
    assert_eq!(r.problems[0].code, ErrorCode::PackageZipInvalid, "{r}");
    assert_eq!(r.problems[0].file, None);
}

/// `files_from_zip` reads the limit from `MAX_FILE_BYTES` and has no
/// per-entry ratio or count limit, so no smaller input reaches the check.
#[test]
fn zip_cannot_unpack_past_the_size_limits() {
    // About 100 KiB of ZIP that unpacks to more than 100 MiB.
    let mut files = fixture();
    let big = MAX_FILE_BYTES as usize + 1;
    files.insert("assets/audio/zeros.mp3".into(), vec![0; big]);
    let zip = files_to_zip(&files);
    assert!(zip.len() < 1 << 20);
    let r = files_from_zip(&zip).unwrap_err();
    assert_eq!(r.problems[0].code, ErrorCode::PackageTooLarge);
    assert_eq!(
        r.problems[0].file.as_deref(),
        Some("assets/audio/zeros.mp3")
    );
    // Exactly at the limit is fine.
    files.insert("assets/audio/zeros.mp3".into(), vec![0; big - 1]);
    let unpacked = files_from_zip(&files_to_zip(&files)).unwrap();
    assert_eq!(unpacked["assets/audio/zeros.mp3"].len(), big - 1);
}

#[test]
fn a_path_with_an_empty_segment_is_not_a_file() {
    // Fuzz (deck_files): `assets/x.webp)/` read as valid, but a ZIP entry
    // ending in `/` is a directory, so `write_zip` lost the file.
    for path in [
        "assets/images/x.webp)/",
        "assets//a.mp3",
        "notes//b.yaml",
        "notes/b.yaml/",
    ] {
        let mut files = fixture();
        files.insert(path.into(), b"notes: []\n".to_vec());
        let r = check_package(&files);
        assert_eq!(r.problems.len(), 1, "{path}: {r}");
        assert_eq!(r.problems[0].code, ErrorCode::PackageUnreadable, "{path}");
        assert_eq!(r.problems[0].file.as_deref(), Some(path));
    }
    // Inside one top-level directory too.
    let mut nested = Files::new();
    for (k, v) in fixture() {
        nested.insert(format!("kaishi/{k}"), v);
    }
    nested.insert("kaishi/assets/x/".into(), vec![1]);
    let r = check_package(&nested);
    assert_eq!(r.problems[0].file.as_deref(), Some("assets/x/"));
    // Files outside `notes/` and `assets/` are not read; the top directory
    // itself is no file at all.
    nested.remove("kaishi/assets/x/");
    nested.insert("kaishi/".into(), vec![1]);
    nested.insert("kaishi/extra//readme".into(), vec![1]);
    assert!(check_package(&nested).is_ok());
}

#[test]
fn cloze_variants_follow_first_appearance_and_dedupe() {
    let text = vec![
        Part::html("<span data-cloze=\"c3\">a</span> <span data-cloze=\"c1\">b</span>"),
        Part::html("<span data-cloze=\"c3\">c</span> <span data-cloze=\"c2\">d</span>"),
    ];
    let n = Note {
        id: "n".into(),
        tags: vec![],
        language: None,
        media: vec![],
        personal: None,
        body: NoteBody::Cloze(Cloze {
            text,
            extra: None,
            typed: false,
        }),
    };
    assert_eq!(n.variant_ids(), ["c3", "c1", "c2"]);
}

#[test]
fn hashes_ignore_formatting_but_not_content() {
    let a = "notes:\n  - {id: x, type: prompt_response, prompt: \"Hello\", answer: World, tags: [b, a]}\n";
    let b = "notes:\n# a comment\n  - type: prompt_response\n    answer:\n      - html: World\n    id: x\n    tags:\n      - a\n      - b\n    prompt: |\n      Hello\n";
    let na = &parse_note_file("notes/a.yaml", a).unwrap().notes[0];
    let nb = &parse_note_file("notes/a.yaml", b).unwrap().notes[0];
    assert_eq!(note_hash(na), note_hash(nb));
    assert_eq!(note_field_hashes(na), note_field_hashes(nb));

    // `side: both` written out is the default.
    let m1 = "notes:\n  - {id: x, type: prompt_response, prompt: p, answer: a, media: [{kind: audio, src: assets/a.mp3}]}\n";
    let m2 = "notes:\n  - {id: x, type: prompt_response, prompt: p, answer: a, media: [{kind: audio, src: assets/a.mp3, side: both}]}\n";
    assert_eq!(
        note_hash(&parse_note_file("notes/a.yaml", m1).unwrap().notes[0]),
        note_hash(&parse_note_file("notes/a.yaml", m2).unwrap().notes[0])
    );

    // A real change changes the hash and only that field's hash.
    let c =
        "notes:\n  - {id: x, type: prompt_response, prompt: Hello, answer: Earth, tags: [a, b]}\n";
    let nc = &parse_note_file("notes/a.yaml", c).unwrap().notes[0];
    assert_ne!(note_hash(na), note_hash(nc));
    let (fa, fc) = (note_field_hashes(na), note_field_hashes(nc));
    assert_eq!(fa["prompt"], fc["prompt"]);
    assert_eq!(fa["tags"], fc["tags"]);
    assert_ne!(fa["answer"], fc["answer"]);
    assert_eq!(fa.keys().collect::<Vec<_>>(), ["answer", "prompt", "tags"]);

    // The note ID is not content: a rename keeps the hash.
    let mut renamed = na.clone();
    renamed.id = "y".into();
    assert_eq!(note_hash(na), note_hash(&renamed));
    // Personal is not content either.
    renamed.personal = Some(vec![Part::html("mine")]);
    assert_eq!(note_hash(na), note_hash(&renamed));
    // Nor a merge field (§11 "Learner edits"): no `personal`, `id`, or
    // `type` key, and the same hashes as without it.
    let with_personal = note_field_hashes(&renamed);
    for key in ["personal", "id", "type"] {
        assert!(!with_personal.contains_key(key), "{key}");
    }
    assert_eq!(with_personal, note_field_hashes(na));

    assert_eq!(
        asset_hash(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn occlusion_masks_hash_per_mask() {
    let p = read_package(&starter_deck("me/x", "X")).unwrap();
    let occ = p
        .notes()
        .find(|n| n.note_type() == NoteType::Occlusion)
        .unwrap();
    let h = note_field_hashes(occ);
    assert!(
        h.contains_key("masks/circle")
            && h.contains_key("masks/triangle")
            && h.contains_key("image")
    );
    let mut moved = occ.clone();
    let NoteBody::Occlusion(o) = &mut moved.body else {
        panic!()
    };
    o.masks[0].shapes[0] = Shape::Rect {
        x: 1.0,
        y: 1.0,
        w: 5.0,
        h: 5.0,
    };
    let h2 = note_field_hashes(&moved);
    assert_ne!(h["masks/circle"], h2["masks/circle"]);
    assert_eq!(h["masks/square"], h2["masks/square"]);
}

#[test]
fn validate_package_checks_models_built_in_code() {
    let mut p = read_package(&fixture()).unwrap();
    assert!(validate_package(&p).is_ok());
    p.note_files[0].notes[1].id = "oxygen".into();
    p.note_files[0].notes[0].tags = vec!["a//b".into()];
    let r = validate_package(&p);
    let file = p.note_files[0].path.as_str();
    type Located<'a> = (
        ErrorCode,
        Option<&'a str>,
        Option<&'a str>,
        Option<usize>,
        Option<&'a str>,
    );
    let got: Vec<Located> = r
        .problems
        .iter()
        .map(|p| {
            (
                p.code,
                p.file.as_deref(),
                p.note_id.as_deref(),
                p.note_index,
                p.field.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (
                ErrorCode::TagEmptyLevel,
                Some(file),
                Some("oxygen"),
                Some(0),
                Some("tags[0]")
            ),
            (
                ErrorCode::IdDuplicateNote,
                Some(file),
                Some("oxygen"),
                Some(1),
                Some("id")
            ),
        ],
        "{r}"
    );

    // Two notes without an ID: each is invalid, not a duplicate.
    p.note_files[0].notes[0].id = String::new();
    p.note_files[0].notes[1].id = String::new();
    let codes: Vec<ErrorCode> = validate_package(&p)
        .problems
        .iter()
        .map(|p| p.code)
        .collect();
    assert!(!codes.contains(&ErrorCode::IdDuplicateNote), "{codes:?}");
}

#[test]
fn report_serializes_to_json() {
    let mut files = fixture();
    files.insert("notes/z.yaml".into(), b"notes:\n  - {id: q, type: prompt_response, prompt: '<p class=\"x\">Hi</p>', answer: 19}\n".to_vec());
    let r = check_package(&files);
    let json: serde_json::Value = serde_json::from_str(&r.to_json()).unwrap();
    let problems = json["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 2, "{r}");
    let class = problems
        .iter()
        .find(|p| p["code"] == "html.class_attribute")
        .unwrap();
    assert_eq!(class["file"], "notes/z.yaml");
    assert_eq!(class["note_id"], "q");
    assert_eq!(class["field"], "prompt");
    assert_eq!(class["line"], 2);
    assert_eq!(class["fix"], "<p>");
    let num = problems
        .iter()
        .find(|p| p["code"] == "field.unquoted_value")
        .unwrap();
    assert_eq!(num["fix"], "answer: \"19\"");
    // Round-trips through serde.
    let back: Report = serde_json::from_str(&r.to_json()).unwrap();
    assert_eq!(back, r);
}

#[test]
fn error_codes_are_unique_and_stable_strings() {
    let mut seen = std::collections::HashSet::new();
    for c in ErrorCode::ALL {
        assert!(seen.insert(c.as_str()), "{c}");
        assert_eq!(serde_json::to_value(c).unwrap(), c.as_str());
        assert!(c.as_str().contains('.'));
    }
}

// ---- Properties -----------------------------------------------------------

mod properties {
    use proptest::prelude::*;

    use inza_deck::*;

    const SHAPES: &str = "assets/images/shapes.png";
    const AUDIO: &str = "assets/audio/a b/私.mp3";

    /// Text (§2): any characters, at least one that is not whitespace.
    fn text() -> impl Strategy<Value = String> {
        (
            "\\PC{0,8}",
            "[^\\s\\p{C}]",
            prop_oneof![
                Just(String::new()),
                "[ \\t\\n\"'#:\\-\\[\\]{}&*!|>%@`\\\\]{0,4}"
            ],
            "\\PC{0,8}",
        )
            .prop_map(|(a, b, c, d)| format!("{a}{b}{c}{d}"))
    }

    /// HTML without markup, and with characters YAML quoting must keep.
    fn html() -> impl Strategy<Value = String> {
        "[a-zA-Z0-9 .,!?'\"()#:\\-\\[\\]{}|>%@`\\\\私é]{0,12}[a-z私]".prop_map(String::from)
    }

    fn id() -> impl Strategy<Value = String> {
        "[a-zA-Z0-9_\\-/.私é#'\"\\[\\]&*!|>%@`]{1,12}"
    }

    fn media() -> impl Strategy<Value = Media> {
        (any::<bool>(), proptest::option::of(text())).prop_map(|(image, t)| Media {
            kind: if image {
                MediaKind::Image
            } else {
                MediaKind::Audio
            },
            src: if image { SHAPES } else { AUDIO }.to_string(),
            alt: if image {
                Some(t.clone().unwrap_or("x".into()))
            } else {
                None
            },
            label: if image { None } else { t },
            side: Side::Both,
        })
    }

    fn content() -> impl Strategy<Value = Content> {
        prop::collection::vec(
            (
                html(),
                proptest::option::of(text()),
                proptest::option::of(prop_oneof![Just("en"), Just("pt-BR")]),
                prop::collection::vec(media(), 0..2),
            )
                .prop_map(|(h, label, language, media)| Part {
                    html: Some(h),
                    label,
                    language: language.map(String::from),
                    media,
                }),
            1..3,
        )
    }

    fn body() -> impl Strategy<Value = NoteBody> {
        prop_oneof![
            (
                content(),
                content(),
                proptest::option::of(content()),
                proptest::option::of(text()),
                proptest::option::of(content())
            )
                .prop_map(|(prompt, answer, hint, typed, reverse)| {
                    NoteBody::PromptResponse(PromptResponse {
                        prompt,
                        answer,
                        hint,
                        typed,
                        reverse,
                    })
                }),
            (html(), id(), any::<bool>(), proptest::option::of(content())).prop_map(
                |(h, c, typed, extra)| {
                    let span = format!(
                        "<span data-cloze=\"{}\">{h}</span>",
                        c.replace('&', "&amp;").replace('"', "&quot;")
                    );
                    NoteBody::Cloze(Cloze {
                        text: vec![Part::html(format!("{h} {span}"))],
                        extra,
                        typed,
                    })
                }
            ),
            (
                text(),
                prop::collection::btree_set(id(), 1..3),
                any::<bool>()
            )
                .prop_map(|(alt, mask_ids, one)| {
                    NoteBody::Occlusion(Occlusion {
                        prompt: None,
                        image: OcclusionImage {
                            src: SHAPES.into(),
                            alt,
                        },
                        masks: mask_ids
                            .into_iter()
                            .map(|id| Mask {
                                id,
                                answer: vec![Part::html("a")],
                                shapes: vec![
                                    Shape::Rect {
                                        x: 1.0,
                                        y: 2.0,
                                        w: 3.5,
                                        h: 4.0,
                                    },
                                    Shape::Polygon {
                                        points: vec![[0.0, 0.0], [10.0, 0.0], [0.0, 10.25]],
                                    },
                                ],
                            })
                            .collect(),
                        hide: if one { Hide::One } else { Hide::All },
                        extra: None,
                    })
                }),
        ]
    }

    fn package() -> impl Strategy<Value = Package> {
        let note = (
            prop::collection::btree_set("[a-z][a-z0-9/\\-]{0,6}[a-z]", 0..3),
            proptest::option::of(Just("ja")),
            prop::collection::vec(media(), 0..2),
            proptest::option::of(content()),
            body(),
        );
        (
            id(),
            text(),
            proptest::option::of(text()),
            prop::collection::vec(prop::collection::vec(note, 0..4), 1..3),
        )
            .prop_map(|(deck_id, title, description, files)| {
                let mut n = 0;
                let note_files = files
                    .into_iter()
                    .enumerate()
                    .map(|(i, notes)| NoteFile {
                        path: format!("notes/{i}/f.yaml"),
                        notes: notes
                            .into_iter()
                            .map(|(tags, language, media, personal, body)| {
                                n += 1;
                                Note {
                                    id: format!("n{n}"),
                                    tags: tags.into_iter().filter(|t| !t.contains("//")).collect(),
                                    language: language.map(String::from),
                                    media,
                                    personal,
                                    body,
                                }
                            })
                            .collect(),
                    })
                    .collect();
                let starter = starter_deck("a/b", "B");
                let mut assets = std::collections::BTreeMap::new();
                assets.insert(SHAPES.to_string(), starter[SHAPES].clone());
                assets.insert(AUDIO.to_string(), vec![0xFF, 0xFB, 0x90, 0x00]);
                Package {
                    manifest: Manifest {
                        format_version: FORMAT_VERSION,
                        id: deck_id,
                        title,
                        description,
                        language: Some("en".into()),
                        license: None,
                    },
                    note_files,
                    assets,
                }
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Export keeps everything (§11 "Source of truth"): a valid package
        /// written and read again is the same package with the same cards.
        #[test]
        fn valid_package_survives_write_and_read(p in package()) {
            let report = validate_package(&p);
            prop_assert!(report.is_ok(), "generated package is invalid:\n{report}");
            let opts = WriteOptions { include_personal: true };
            let files = write_package(&p, &opts);
            let again = read_package(&files).map_err(|r| {
                let text: Vec<String> = files.iter().filter(|(k, _)| k.ends_with(".yaml"))
                    .map(|(k, v)| format!("# {k}\n{}", String::from_utf8_lossy(v))).collect();
                TestCaseError::fail(format!("{r}\n{}", text.join("\n")))
            })?;
            prop_assert_eq!(&again, &p);
            prop_assert_eq!(again.cards(), p.cards());
            prop_assert_eq!(write_package(&again, &opts), files);
        }

        #[test]
        fn zip_round_trips_files(
            files in prop::collection::btree_map(
                "[a-zA-Z0-9 _.\\-私]{1,6}(/[a-zA-Z0-9 _\\-私]{1,6}){0,2}",
                prop::collection::vec(any::<u8>(), 0..64),
                0..8,
            )
        ) {
            // A path that is also a directory of another path cannot be in
            // a ZIP and on disk at once.
            // `..` is unsafe and rejected (tested above).
            let files: Files = files.iter().filter(|(k, _)| {
                !files.keys().any(|o| o.starts_with(&format!("{k}/")))
                    && !k.split('/').any(|s| s == "..")
            }).map(|(k, v)| (k.clone(), v.clone())).collect();
            let back = files_from_zip(&files_to_zip(&files)).map_err(|r| TestCaseError::fail(r.to_string()))?;
            prop_assert_eq!(back, files);
        }

        /// §5: an ID is accepted exactly when it is non-empty and has no
        /// whitespace, control character, `:`, `{`, or `}`. §3: a tag is
        /// accepted exactly when it is non-empty, has no whitespace, and no
        /// `/`-separated level is empty.
        #[test]
        fn id_and_tag_checks_hold_for_any_string(s in "\\PC{0,12}|.{0,12}|[ :{}/\\t\\u{0}-\\u{1f}a]{0,6}") {
            let id_ok = !s.is_empty()
                && !s.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, ':' | '{' | '}'));
            prop_assert_eq!(check_id(&s).is_ok(), id_ok, "{:?}", s);
            let tag_ok = !s.is_empty()
                && !s.chars().any(char::is_whitespace)
                && s.split('/').all(|l| !l.is_empty());
            prop_assert_eq!(check_tag(&s).is_ok(), tag_ok, "{:?}", s);
        }
    }
}

/// Two entries with no name are one broken archive, not two entries
/// named `` (found by the deck_zip fuzz target).
#[test]
fn a_zip_with_two_unnamed_entries_is_invalid() {
    let mut files = std::collections::BTreeMap::new();
    files.insert("a".to_string(), b"x".to_vec());
    files.insert("b".to_string(), b"y".to_vec());
    let mut zip = files_to_zip(&files);
    // In each central directory header, move the name into the comment.
    let mut i = 0;
    while i + 34 <= zip.len() {
        if zip[i..i + 4] == *b"PK\x01\x02" {
            assert_eq!(zip[i + 30..i + 34], [0; 4], "no extra field or comment");
            let name = [zip[i + 28], zip[i + 29]];
            zip[i + 28..i + 30].copy_from_slice(&[0, 0]);
            zip[i + 32..i + 34].copy_from_slice(&name);
        }
        i += 1;
    }
    let r = files_from_zip(&zip).unwrap_err();
    assert!(!r.problems.is_empty());
    for p in &r.problems {
        assert_eq!(
            (p.code, p.file.as_deref()),
            (ErrorCode::PackageZipInvalid, None),
            "{r}"
        );
    }
}

#[test]
fn a_zip_with_two_entries_of_one_name_is_refused() {
    // Two entries, then the second renamed to the first name in the bytes
    // (a ZIP writer refuses duplicates; other tools do not).
    let mut files = fixture();
    files.insert("notes/zz-a.yaml".into(), b"notes: []\n".to_vec());
    files.insert("notes/zz-b.yaml".into(), b"notes: []\n".to_vec());
    let mut zip = files_to_zip(&files);
    let (from, to) = (b"notes/zz-b.yaml", b"notes/zz-a.yaml");
    let mut i = 0;
    while i + from.len() <= zip.len() {
        if &zip[i..i + from.len()] == from {
            zip[i..i + from.len()].copy_from_slice(to);
        }
        i += 1;
    }
    let r = files_from_zip(&zip).unwrap_err();
    assert_eq!(r.problems[0].code, ErrorCode::PackageZipLayout, "{r}");
    assert_eq!(r.problems[0].file.as_deref(), Some("notes/zz-a.yaml"));
}

/// A fresh empty directory under the system temp directory.
fn temp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("inza-deck-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Every scan of a package (in-memory files, a ZIP in memory, a folder,
/// a ZIP file) gives the model and the problems of `read_package`, with
/// the info of each asset as if read in memory.
fn scans_agree(name: &str, files: &Files) {
    let dir = temp_dir(name);
    let folder = dir.join("pkg");
    write_dir(&folder, files).unwrap();
    let zip = files_to_zip(files);
    let zip_path = dir.join("pkg.zip");
    std::fs::write(&zip_path, &zip).unwrap();
    let want = read_package(files);
    let scans = [
        ("files", scan_files(files.clone())),
        ("zip", scan_zip(zip.clone())),
        ("folder", scan_path(&folder)),
        ("zip file", scan_path(&zip_path)),
    ];
    for (kind, got) in scans {
        match (&want, got) {
            (Ok(p), Ok(s)) => {
                let mut model = p.clone();
                model.assets.clear();
                assert_eq!(s.package, model, "{name} {kind}");
                let infos: Vec<(&String, AssetInfo)> = p
                    .assets
                    .iter()
                    .map(|(k, v)| (k, AssetInfo::of(v)))
                    .collect();
                let got: Vec<(&String, AssetInfo)> =
                    s.assets.iter().map(|(k, a)| (k, a.info.clone())).collect();
                assert_eq!(got, infos, "{name} {kind}");
                for (k, a) in &s.assets {
                    let mut bytes = Vec::new();
                    a.copy_to(&mut |c| {
                        bytes.extend_from_slice(c);
                        Ok(())
                    })
                    .unwrap();
                    assert!(bytes == p.assets[k], "{name} {kind} {k}");
                }
            }
            (Err(w), Err(g)) => {
                let key = |r: &Report| {
                    let mut v: Vec<String> = r.problems.iter().map(|p| p.to_string()).collect();
                    v.sort();
                    v
                };
                assert_eq!(key(&g), key(w), "{name} {kind}");
            }
            (w, g) => panic!("{name} {kind}: {w:?} but {g:?}"),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scans_read_what_the_in_memory_read_reads() {
    scans_agree("kaishi", &fixture());
    // An occlusion image, its size checked from the scanned header.
    let starter = starter_deck("me/s", "S");
    scans_agree("starter", &starter);
    // One top-level directory, with macOS litter.
    let mut nested = Files::new();
    for (k, v) in &starter {
        nested.insert(format!("s/{k}"), v.clone());
    }
    nested.insert("__MACOSX/s/._deck.yaml".into(), vec![0, 1]);
    scans_agree("nested", &nested);
    // Problems: an animated occlusion image; an asset in the wrong case.
    let img = "assets/images/shapes.png".to_string();
    assert!(starter.contains_key(&img));
    let anim =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/assets/anim.gif"))
            .unwrap();
    let mut bad = starter.clone();
    bad.insert(img.clone(), anim);
    scans_agree("animated", &bad);
    let mut bad = starter.clone();
    let png = bad.remove(&img).unwrap();
    bad.insert("assets/images/Shapes.png".into(), png);
    scans_agree("case", &bad);
    let mut no_deck = starter.clone();
    no_deck.remove("deck.yaml");
    scans_agree("no-deck", &no_deck);
}

/// The asset bytes stay in the folder; a change after the scan fails the
/// copy instead of storing other bytes under the scanned hash.
#[test]
fn a_scanned_asset_changed_on_disk_does_not_copy() {
    let dir = temp_dir("changed");
    let files = starter_deck("me/c", "C");
    write_dir(&dir, &files).unwrap();
    let s = scan_path(&dir).unwrap();
    let (path, asset) = s.assets.iter().next().unwrap();
    assert!(matches!(asset.source, AssetSource::File(_)));
    let mut changed = files[path].clone();
    changed[0] ^= 1;
    std::fs::write(dir.join(path), &changed).unwrap();
    let e = asset.copy_to(&mut |_| Ok(())).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
    // Longer, too.
    changed = files[path].clone();
    changed.push(0);
    std::fs::write(dir.join(path), &changed).unwrap();
    assert!(asset.copy_to(&mut |_| Ok(())).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder has the size limits of a ZIP, and only regular files in the
/// package are read.
#[cfg(unix)]
#[test]
fn a_folder_scan_reads_only_safe_files_within_the_limits() {
    let dir = temp_dir("safe");
    let pkg = dir.join("pkg");
    write_dir(&pkg, &starter_deck("me/f", "F")).unwrap();
    let only = |r: Report, file: &str| {
        assert_eq!(r.problems.len(), 1, "{r}");
        assert!(
            matches!(
                r.problems[0].code,
                ErrorCode::PackageUnreadable | ErrorCode::PackageTooLarge
            ),
            "{r}"
        );
        assert_eq!(r.problems[0].file.as_deref(), Some(file), "{r}");
        r.problems[0].message.clone()
    };
    // A sparse file one byte over the limit takes no disk space.
    let big = std::fs::File::create(pkg.join("assets/big.mp3")).unwrap();
    big.set_len(MAX_FILE_BYTES + 1).unwrap();
    let m = only(scan_path(&pkg).unwrap_err(), "assets/big.mp3");
    assert!(m.contains("larger than 100 MiB"), "{m}");
    std::fs::remove_file(pkg.join("assets/big.mp3")).unwrap();
    // A link out of the package.
    std::fs::write(dir.join("secret"), b"key").unwrap();
    std::os::unix::fs::symlink(dir.join("secret"), pkg.join("assets/s.mp3")).unwrap();
    let m = only(scan_path(&pkg).unwrap_err(), "assets/s.mp3");
    assert!(m.contains("outside the package"), "{m}");
    std::fs::remove_file(pkg.join("assets/s.mp3")).unwrap();
    // A link inside the package reads its target.
    let first = std::fs::read_dir(pkg.join("assets/images"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::os::unix::fs::symlink(&first, pkg.join("assets/link.png")).unwrap();
    assert!(
        scan_path(&pkg)
            .unwrap()
            .assets
            .contains_key("assets/link.png")
    );
    std::fs::remove_file(pkg.join("assets/link.png")).unwrap();
    // A FIFO does not block the scan.
    let fifo = pkg.join("assets/f.mp3");
    let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let m = only(scan_path(&pkg).unwrap_err(), "assets/f.mp3");
    assert!(m.contains("not a regular file"), "{m}");
    let _ = std::fs::remove_dir_all(&dir);
}
