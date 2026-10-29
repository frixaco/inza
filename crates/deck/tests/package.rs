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
        // Writing is stable.
        assert_eq!(write_package(&again, &WriteOptions::default()), written);
        // And through a ZIP.
        let zipped =
            read_package(&files_from_zip(&write_zip(&p, &WriteOptions::default())).unwrap())
                .unwrap();
        assert_eq!(zipped, p);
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
}

#[test]
fn zip_cannot_unpack_past_the_size_limits() {
    // About 100 KiB of ZIP that unpacks to more than 100 MiB.
    let mut files = fixture();
    let big = MAX_FILE_BYTES as usize + 1;
    files.insert("assets/audio/zeros.mp3".into(), vec![0; big]);
    let zip = files_to_zip(&files);
    assert!(zip.len() < 1 << 20);
    let r = files_from_zip(&zip).unwrap_err();
    assert_eq!(r.problems[0].code, ErrorCode::PackageZipInvalid);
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
fn load_order_is_code_point_order_of_paths() {
    let mut files = Files::new();
    files.insert(
        "deck.yaml".into(),
        b"format: open-deck\nid: a/b\ntitle: T\n".to_vec(),
    );
    let note = |id: &str| {
        format!("notes:\n  - {{id: n{id}, type: prompt_response, prompt: p, answer: a}}\n")
            .into_bytes()
    };
    // Upper case sorts before lower case; `Z` before `a`; `b/` after `b.`.
    files.insert("notes/b/z.yaml".into(), note("4"));
    files.insert("notes/a.yaml".into(), note("2"));
    files.insert("notes/Z.yaml".into(), note("1"));
    files.insert("notes/b.yaml".into(), note("3"));
    files.insert("notes/é.yaml".into(), note("5"));
    let p = read_package(&files).unwrap();
    let ids: Vec<&str> = p.notes().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["n1", "n2", "n3", "n4", "n5"]);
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
    let codes: Vec<ErrorCode> = validate_package(&p)
        .problems
        .iter()
        .map(|p| p.code)
        .collect();
    assert!(codes.contains(&ErrorCode::IdDuplicateNote));
    assert!(codes.contains(&ErrorCode::TagEmptyLevel));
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
