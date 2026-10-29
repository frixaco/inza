//! Whole packages (DECK_DESIGN §1–§11) built from structured input: a base
//! package (the §13 example, the starter deck, or nothing), then file
//! operations whose paths come mostly from a fixed set and whose texts are
//! the fixture files mutated (byte flips, truncation, odd tokens). Checks:
//!
//! - `read_package`, `check_package`, and `validate_package` never panic or
//!   hang;
//! - every problem names a file path;
//! - the verdict and the problems are deterministic;
//! - a package that reads OK passes `validate_package` (the model validator
//!   agrees with the reader);
//! - `write_package` → `read_package` gives an equal package with the same
//!   cards, writing is a fixed point, and the written files survive
//!   `files_to_zip` → `files_from_zip` unchanged.
#![no_main]

use arbitrary::Arbitrary;
use inza_deck::{
    Files, WriteOptions, check_package, files_from_zip, files_to_zip, read_package, starter_deck,
    validate_package, write_package,
};
use libfuzzer_sys::fuzz_target;

const KAISHI_DECK: &str = include_str!("../../crates/deck/tests/fixtures/kaishi/deck.yaml");
const KAISHI_NOTES: &str =
    include_str!("../../crates/deck/tests/fixtures/kaishi/notes/0001-0250.yaml");
const STARTER_DECK: &str = include_str!("../../crates/deck/templates/starter/deck.yaml");
const STARTER_NOTES: &str = include_str!("../../crates/deck/templates/starter/notes/examples.yaml");
/// Texts to mutate: the fixtures and small notes of each type.
const TEXTS: &[&str] = &[
    KAISHI_DECK,
    KAISHI_NOTES,
    STARTER_DECK,
    STARTER_NOTES,
    "notes: []\n",
    "format: open-deck\nformat_version: 1\nid: a/b\ntitle: T\ndescription: D\nlanguage: ja\nlicense: CC0\n",
    "notes:\n  - {id: n1, type: prompt_response, prompt: P, answer: A, tags: [a/b, c]}\n",
    "notes:\n  - id: c\n    type: cloze\n    typed: true\n    text: x <span data-cloze=\"c1\" title=\"h\">y</span> <span data-cloze=\"c2\">z</span>\n    extra: E\n",
    "notes:\n  - id: o\n    type: occlusion\n    hide: one\n    image: {src: assets/images/x.png, alt: A}\n    masks:\n      - id: m1\n        answer: A\n        shapes:\n          - {kind: ellipse, x: 0, y: 0, w: 5, h: 5}\n          - {kind: polygon, points: [[0, 0], [9, 0], [0, 9]]}\n",
    "notes:\n  - id: m\n    type: prompt_response\n    prompt:\n      - media:\n          - {kind: image, src: assets/images/x.webp, alt: X, side: front}\n    answer:\n      - label: L\n        html: <b>a</b>\n        language: en\n        media: [{kind: audio, src: assets/audio/a.mp3, label: L, side: back}]\n    media: [{kind: video, src: assets/video/v.mp4}]\n    personal: mine\n",
];

const ASSETS: &[&[u8]] = &[
    include_bytes!("../../crates/deck/tests/fixtures/assets/still.png"),
    include_bytes!("../../crates/deck/tests/fixtures/assets/still.webp"),
    include_bytes!("../../crates/deck/tests/fixtures/assets/still.gif"),
    include_bytes!("../../crates/deck/tests/fixtures/assets/still.jpg"),
    include_bytes!("../../crates/deck/tests/fixtures/assets/anim.gif"),
    include_bytes!("../../crates/deck/tests/fixtures/assets/sized.svg"),
    include_bytes!("../../crates/deck/tests/fixtures/assets/unsized.svg"),
    include_bytes!("../../crates/deck/tests/fixtures/assets/a.mp3"),
    b"",
];

const PATHS: &[&str] = &[
    "deck.yaml",
    "notes/a.yaml",
    "notes/sub/b.yaml",
    "notes/0001-0250.yaml",
    "notes/examples.yaml",
    "notes/a.yml",
    "notes/z.txt",
    "notes/.hidden.yaml",
    "assets/images/x.webp",
    "assets/images/x.png",
    "assets/images/shapes.png",
    "assets/images/jikosyoukai_man.webp",
    "assets/audio/a.mp3",
    "assets/audio/watashi.mp3",
    "assets/video/v.mp4",
    "top/deck.yaml",
    "top/notes/a.yaml",
    "other/deck.yaml",
    "__MACOSX/._deck.yaml",
    ".DS_Store",
    "Deck.yaml",
    "notes/私.yaml",
];

/// Odd tokens to insert into YAML.
const TOKENS: &[&str] = &[
    "\n",
    "\r\n",
    "\t",
    " ",
    "\0",
    "\u{7}",
    "\u{feff}",
    "\u{200b}",
    "\u{202e}",
    "\u{301}",
    "e\u{301}",
    "\u{e9}",
    "\u{85}",
    "\u{2028}",
    ": ",
    "- ",
    "[",
    "]",
    "{",
    "}",
    ",",
    "#",
    "&a ",
    "*a",
    "!t ",
    "!!str ",
    "<<: ",
    "? ",
    "|\n",
    ">-\n",
    "'",
    "\"",
    "\\",
    "---\n",
    "...\n",
    "%YAML 1.2\n",
    "null",
    "~",
    "true",
    "19",
    "-0",
    "1e999",
    ".nan",
    ".inf",
    "0x1F",
    "0o7",
    "\"\"",
    "[]",
    "{}",
    "id: n1\n",
    "type: cloze\n",
    "tags: [a, a]\n",
    "language: english\n",
    "<b>",
    "</b>",
    "&amp;",
    "<span data-cloze=\"c1\">",
    "</span>",
    "<img src=x>",
    "side: front\n",
    "kind: polygon\n",
    "assets/../x",
    "https://x",
    "data:,",
    "notes:\n",
    "  - ",
    "    ",
];

#[derive(Arbitrary, Debug)]
enum PathSel {
    Fixed(u8),
    Raw(String),
    /// A fixed path with extra text appended.
    Suffix(u8, String),
}

impl PathSel {
    fn get(&self) -> String {
        match self {
            PathSel::Fixed(i) => PATHS[*i as usize % PATHS.len()].to_string(),
            PathSel::Raw(s) => s.clone(),
            PathSel::Suffix(i, s) => format!("{}{s}", PATHS[*i as usize % PATHS.len()]),
        }
    }
}

#[derive(Arbitrary, Debug)]
enum Edit {
    Flip {
        at: u16,
        bit: u8,
    },
    Truncate(u16),
    Token {
        at: u16,
        token: u8,
    },
    Text {
        at: u16,
        text: String,
    },
    Remove {
        at: u16,
        len: u8,
    },
    /// Repeats a slice many times (deep nesting, huge strings, many keys).
    Repeat {
        at: u16,
        len: u8,
        times: u16,
    },
}

fn apply(bytes: &mut Vec<u8>, edit: &Edit) {
    let pos = |at: u16, len: usize| if len == 0 { 0 } else { at as usize % (len + 1) };
    match edit {
        Edit::Flip { at, bit } => {
            if !bytes.is_empty() {
                let i = *at as usize % bytes.len();
                bytes[i] ^= 1 << (bit % 8);
            }
        }
        Edit::Truncate(at) => {
            let i = pos(*at, bytes.len());
            bytes.truncate(i);
        }
        Edit::Token { at, token } => {
            let i = pos(*at, bytes.len());
            let t = TOKENS[*token as usize % TOKENS.len()];
            bytes.splice(i..i, t.bytes());
        }
        Edit::Text { at, text } => {
            let i = pos(*at, bytes.len());
            bytes.splice(i..i, text.bytes());
        }
        Edit::Remove { at, len } => {
            let i = pos(*at, bytes.len());
            let end = (i + *len as usize).min(bytes.len());
            bytes.drain(i..end);
        }
        Edit::Repeat { at, len, times } => {
            let i = pos(*at, bytes.len());
            let end = (i + *len as usize).min(bytes.len());
            let piece = bytes[i..end].to_vec();
            // Files stay under about 64 KiB, so one run stays within the
            // timeout under ASan (large input is tested in crates/deck).
            let room = (1usize << 16).saturating_sub(bytes.len());
            let times = (*times as usize).min(room / piece.len().max(1));
            let mut grown = Vec::with_capacity(piece.len() * times);
            for _ in 0..times {
                grown.extend_from_slice(&piece);
            }
            bytes.splice(i..i, grown);
        }
    }
}

#[derive(Arbitrary, Debug)]
enum Body {
    Text { text: u8, edits: Vec<Edit> },
    Asset(u8),
    Raw(Vec<u8>),
}

impl Body {
    fn get(&self) -> Vec<u8> {
        match self {
            Body::Text { text, edits } => {
                let mut b = TEXTS[*text as usize % TEXTS.len()].as_bytes().to_vec();
                for e in edits.iter().take(16) {
                    apply(&mut b, e);
                }
                b
            }
            Body::Asset(i) => ASSETS[*i as usize % ASSETS.len()].to_vec(),
            Body::Raw(b) => b.clone(),
        }
    }
}

#[derive(Arbitrary, Debug)]
enum Op {
    Set(PathSel, Body),
    Remove(PathSel),
    /// Mutates a file of the package in place.
    Edit(u8, Vec<Edit>),
    /// Moves everything into one top-level directory.
    Nest(String),
}

#[derive(Arbitrary, Debug)]
struct Input {
    base: u8,
    ops: Vec<Op>,
}

fn base(which: u8) -> Files {
    let mut files = Files::new();
    match which % 3 {
        0 => {
            files.insert("deck.yaml".into(), KAISHI_DECK.as_bytes().to_vec());
            files.insert(
                "notes/0001-0250.yaml".into(),
                KAISHI_NOTES.as_bytes().to_vec(),
            );
            for (path, bytes) in [
                (
                    "assets/audio/watashi.mp3",
                    &include_bytes!(
                        "../../crates/deck/tests/fixtures/kaishi/assets/audio/watashi.mp3"
                    )[..],
                ),
                (
                    "assets/audio/watashi-sentence.mp3",
                    &include_bytes!(
                        "../../crates/deck/tests/fixtures/kaishi/assets/audio/watashi-sentence.mp3"
                    )[..],
                ),
                (
                    "assets/images/jikosyoukai_man.webp",
                    &include_bytes!(
                        "../../crates/deck/tests/fixtures/kaishi/assets/images/jikosyoukai_man.webp"
                    )[..],
                ),
            ] {
                files.insert(path.into(), bytes.to_vec());
            }
        }
        1 => files = starter_deck("me/demo", "Demo"),
        _ => {}
    }
    files
}

fuzz_target!(|input: Input| {
    let mut files = base(input.base);
    for op in input.ops.iter().take(24) {
        match op {
            Op::Set(p, b) => {
                files.insert(p.get(), b.get());
            }
            Op::Remove(p) => {
                files.remove(&p.get());
            }
            Op::Edit(i, edits) => {
                if let Some(key) = files.keys().nth(*i as usize % files.len().max(1)).cloned() {
                    let bytes = files.get_mut(&key).unwrap();
                    for e in edits.iter().take(16) {
                        apply(bytes, e);
                    }
                }
            }
            Op::Nest(dir) => {
                files = files
                    .into_iter()
                    .map(|(k, v)| (format!("{dir}/{k}"), v))
                    .collect();
            }
        }
    }

    let report = check_package(&files);
    assert_eq!(
        report,
        check_package(&files),
        "verdict is not deterministic"
    );
    for p in &report.problems {
        assert!(
            p.file.as_deref().is_some_and(|f| !f.is_empty()),
            "problem without a file: {p:?}"
        );
    }
    let package = match read_package(&files) {
        Ok(p) => p,
        Err(r) => {
            assert!(
                !r.problems.is_empty(),
                "a rejected package lists its problems"
            );
            assert_eq!(r, report, "read_package and check_package disagree");
            return;
        }
    };
    assert!(report.is_ok(), "read_package and check_package disagree");
    let model = validate_package(&package);
    assert!(
        model.is_ok(),
        "validate_package rejects a package that reads OK:\n{model}"
    );

    let opts = WriteOptions {
        include_personal: true,
    };
    let written = write_package(&package, &opts);
    let again =
        read_package(&written).unwrap_or_else(|r| panic!("written package must read back:\n{r}"));
    assert_eq!(again, package, "round trip changed the package");
    assert_eq!(again.cards(), package.cards());
    assert_eq!(
        write_package(&again, &opts),
        written,
        "writing is not stable"
    );
    let unzipped = files_from_zip(&files_to_zip(&written)).expect("written ZIP reads back");
    assert_eq!(unzipped, written, "ZIP round trip changed the files");
});
