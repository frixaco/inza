//! Strict YAML reading of `deck.yaml` and note files (DECK_DESIGN §1–§8) on
//! arbitrary text. Bytes that are not UTF-8 are read lossily, so every
//! input reaches the parser. Checks:
//!
//! - no panic, no stack overflow on deep nesting, no timeout;
//! - every problem names the file it was found in;
//! - the verdict and the problems are deterministic;
//! - a file that reads OK, written back by the writer, reads to an equal
//!   model (formatting-only differences are allowed, §11), and writing is a
//!   fixed point.
#![no_main]

use inza_deck::{
    Problem, WriteOptions, parse_manifest, parse_note_file, write_manifest, write_note_file,
};
use libfuzzer_sys::fuzz_target;

const NOTES: &str = "notes/fuzz.yaml";

fn names_file(problems: &[Problem], file: &str) {
    for p in problems {
        assert_eq!(
            p.file.as_deref(),
            Some(file),
            "problem without its file: {p:?}"
        );
    }
}

fn manifest(text: &str) {
    let first = parse_manifest(text);
    assert_eq!(
        first,
        parse_manifest(text),
        "manifest verdict is not deterministic"
    );
    match first {
        Ok(m) => {
            let written = write_manifest(&m);
            let again = parse_manifest(&written).unwrap_or_else(|ps| {
                panic!("written deck.yaml must read back:\n{written}\n{ps:#?}")
            });
            assert_eq!(
                again, m,
                "deck.yaml round trip changed the model:\n{written}"
            );
            assert_eq!(write_manifest(&again), written, "writing is not stable");
        }
        Err(ps) => {
            assert!(!ps.is_empty(), "a rejected deck.yaml lists its problems");
            names_file(&ps, "deck.yaml");
        }
    }
}

fn notes(text: &str) {
    let first = parse_note_file(NOTES, text);
    assert_eq!(
        first,
        parse_note_file(NOTES, text),
        "note file verdict is not deterministic"
    );
    match first {
        Ok(f) => {
            let opts = WriteOptions {
                include_personal: true,
            };
            let written = write_note_file(&f.notes, &opts);
            let again = parse_note_file(NOTES, &written).unwrap_or_else(|ps| {
                panic!("written note file must read back:\n{written}\n{ps:#?}")
            });
            assert_eq!(
                again, f,
                "note file round trip changed the model:\n{written}"
            );
            assert_eq!(
                write_note_file(&again.notes, &opts),
                written,
                "writing is not stable"
            );
        }
        Err(ps) => {
            assert!(!ps.is_empty(), "a rejected note file lists its problems");
            names_file(&ps, NOTES);
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    manifest(&text);
    notes(&text);
});
