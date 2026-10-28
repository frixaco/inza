//! Snapshot tests over the shared card fixtures in `fixtures/`.
//!
//! Each `fixtures/cards/<name>.json` holds a note (and optional render
//! options). Its `<name>.expected.json` holds every card side the note
//! renders to. These files are also the cross-platform screenshot set.
//!
//! To accept new output, run with `INZA_UPDATE_FIXTURES=1` and review the
//! diff of the expected files.

use std::fs;
use std::path::{Path, PathBuf};

use inza_render::{Card, Note, RenderOptions, Side, card_variants, render_card, sanitize_html};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    #[allow(dead_code)]
    description: String,
    note: Note,
    #[serde(default)]
    options: Option<RenderOptions>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rendered {
    variant: String,
    side: Side,
    card: Card,
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn updating() -> bool {
    std::env::var_os("INZA_UPDATE_FIXTURES").is_some()
}

fn check(expected_path: &Path, actual: &Value, failures: &mut Vec<String>) {
    let text = serde_json::to_string_pretty(actual).unwrap() + "\n";
    if updating() {
        fs::write(expected_path, text).unwrap();
        return;
    }
    match fs::read_to_string(expected_path) {
        Ok(expected) => {
            let expected: Value = serde_json::from_str(&expected).unwrap();
            if &expected != actual {
                failures.push(format!(
                    "{} differs. Actual:\n{text}",
                    expected_path.display()
                ));
            }
        }
        Err(_) => failures.push(format!("{} is missing", expected_path.display())),
    }
}

#[test]
fn card_fixtures() {
    let dir = fixtures_dir().join("cards");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| {
            let name = p.file_name().unwrap().to_str().unwrap();
            name.ends_with(".json") && !name.ends_with(".expected.json")
        })
        .collect();
    paths.sort();
    assert!(paths.len() >= 20, "fixtures missing in {}", dir.display());
    let mut failures = Vec::new();
    for path in paths {
        let fixture: Fixture = serde_json::from_str(&fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let options = fixture.options.unwrap_or_default();
        let mut rendered = Vec::new();
        for variant in card_variants(&fixture.note) {
            for side in [Side::Front, Side::Back] {
                let card = render_card(&fixture.note, &variant, side, &options).unwrap();
                // The JSON form reads back to the same tree.
                let json = serde_json::to_string(&card).unwrap();
                let back: Card = serde_json::from_str(&json).unwrap();
                assert_eq!(back, card, "{}: JSON round trip", path.display());
                rendered.push(Rendered {
                    variant: variant.clone(),
                    side,
                    card,
                });
            }
        }
        let expected = path.with_extension("expected.json");
        check(
            &expected,
            &serde_json::to_value(&rendered).unwrap(),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SanitizeCase {
    name: String,
    html: String,
    #[serde(default)]
    cloze: bool,
}

#[test]
fn sanitize_fixtures() {
    let dir = fixtures_dir();
    let cases: Vec<SanitizeCase> =
        serde_json::from_str(&fs::read_to_string(dir.join("sanitize.json")).unwrap()).unwrap();
    let actual: Vec<Value> = cases
        .iter()
        .map(|case| {
            serde_json::json!({
                "name": case.name,
                "html": sanitize_html(&case.html, case.cloze),
            })
        })
        .collect();
    let mut failures = Vec::new();
    check(
        &dir.join("sanitize.expected.json"),
        &Value::Array(actual),
        &mut failures,
    );
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

fn load(name: &str) -> Note {
    let path = fixtures_dir().join("cards").join(format!("{name}.json"));
    let fixture: Fixture = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    fixture.note
}

fn json(note: &Note, variant: &str, side: Side) -> String {
    let card = render_card(note, variant, side, &RenderOptions::default()).unwrap();
    serde_json::to_string(&card).unwrap()
}

/// DECK_DESIGN §11: hidden cloze answers are absent, not merely invisible.
#[test]
fn hidden_answers_are_absent() {
    for (fixture, variant, hidden) in [
        ("03-wa-topic", "c1", &["は"][..]),
        ("04-de-tisch", "", &["Tisch"]),
        ("05-rust-move", "c1", &["moves"]),
        ("10-ruby-in-cloze", "c1", &["私", "わたし"]),
        ("10-ruby-in-cloze", "c2", &["学生", "がくせい"]),
        ("15-math", "c1", &["mfrac", "msqrt"]),
        ("20-cloze-in-code", "c1", &["def"]),
    ] {
        let note = load(fixture);
        let front = json(&note, variant, Side::Front);
        let back = json(&note, variant, Side::Back);
        for text in hidden {
            assert!(
                !front.contains(text),
                "{fixture} {variant}: {text} on the front"
            );
            assert!(
                back.contains(text),
                "{fixture} {variant}: {text} not on the back"
            );
        }
    }
    // Back-only fields and media are absent on the front.
    let note = load("02-kaishi-watashi");
    let front = json(&note, "", Side::Front);
    assert!(!front.contains("I am Ann."));
    assert!(!front.contains("watashi.mp3"));
}

#[test]
fn unknown_variants_are_errors() {
    let note = load("01-oxygen");
    assert_eq!(card_variants(&note), vec![String::new()]);
    for variant in ["reverse", "c1"] {
        let error = render_card(&note, variant, Side::Front, &RenderOptions::default());
        assert_eq!(
            error,
            Err(inza_render::RenderError::UnknownVariant {
                variant: variant.to_string()
            })
        );
    }
    assert_eq!(card_variants(&load("11-multi-cloze")), ["c2", "c1", "c3"]);
    assert_eq!(
        card_variants(&load("07-knee-ligaments")),
        ["acl", "meniscus"]
    );
}

#[test]
fn expected_answer_text() {
    use inza_render::expected_answer;
    assert_eq!(
        expected_answer("<ruby>私<rp>(</rp><rt>わたし</rt><rp>)</rp></ruby>"),
        "私"
    );
    assert_eq!(expected_answer(" <b>der</b>\n  Tisch "), "der Tisch");
}
