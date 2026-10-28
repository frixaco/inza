//! Typed answers: comparing what the learner typed with the expected answer
//! (DECK_DESIGN §8, "Typed answers").

use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffTag, capture_diff_slices};
use unicode_normalization::UnicodeNormalization;

/// How a diff segment relates the two texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    /// In both texts.
    Same,
    /// Typed, but not in the expected answer (wrong or extra).
    Extra,
    /// In the expected answer, but not typed.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSegment {
    pub kind: DiffKind,
    pub text: String,
}

/// The result of comparing a typed answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedComparison {
    /// The typed text, trimmed and in NFC.
    pub typed: String,
    /// The expected text, trimmed and in NFC.
    pub expected: String,
    pub correct: bool,
    /// Character-level diff in reading order. The typed text is the `same`
    /// and `extra` segments; the expected text is the `same` and `missing`
    /// segments. Where both differ, `extra` comes before `missing`.
    pub segments: Vec<DiffSegment>,
}

fn normalize(text: &str) -> String {
    text.trim().nfc().collect::<String>().trim().to_string()
}

/// Compares a typed answer with the expected one: both are trimmed and
/// compared in Unicode NFC, character by character.
pub fn compare_typed(typed: &str, expected: &str) -> TypedComparison {
    let typed = normalize(typed);
    let expected = normalize(expected);
    let a: Vec<char> = typed.chars().collect();
    let b: Vec<char> = expected.chars().collect();
    let mut segments: Vec<DiffSegment> = Vec::new();
    let mut push = |kind: DiffKind, chars: &[char]| {
        if chars.is_empty() {
            return;
        }
        let text: String = chars.iter().collect();
        if let Some(last) = segments.last_mut()
            && last.kind == kind
        {
            last.text.push_str(&text);
        } else {
            segments.push(DiffSegment { kind, text });
        }
    };
    for op in capture_diff_slices(Algorithm::Myers, &a, &b) {
        let (tag, old, new) = op.as_tag_tuple();
        match tag {
            DiffTag::Equal => push(DiffKind::Same, &a[old]),
            DiffTag::Delete => push(DiffKind::Extra, &a[old]),
            DiffTag::Insert => push(DiffKind::Missing, &b[new]),
            DiffTag::Replace => {
                push(DiffKind::Extra, &a[old]);
                push(DiffKind::Missing, &b[new]);
            }
        }
    }
    TypedComparison {
        correct: typed == expected,
        typed,
        expected,
        segments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(kind: DiffKind, text: &str) -> DiffSegment {
        DiffSegment {
            kind,
            text: text.to_string(),
        }
    }

    #[test]
    fn exact_after_trim_and_nfc() {
        // "é" decomposed vs composed.
        let c = compare_typed("  cafe\u{301} ", "café");
        assert!(c.correct);
        assert_eq!(c.segments, vec![seg(DiffKind::Same, "café")]);
    }

    #[test]
    fn marks_differences() {
        let c = compare_typed("der Tsch", "der Tisch");
        assert!(!c.correct);
        assert_eq!(
            c.segments,
            vec![
                seg(DiffKind::Same, "der T"),
                seg(DiffKind::Missing, "i"),
                seg(DiffKind::Same, "sch"),
            ]
        );
        let c = compare_typed("die Tisch", "der Tisch");
        assert_eq!(
            c.segments,
            vec![
                seg(DiffKind::Same, "d"),
                seg(DiffKind::Extra, "i"),
                seg(DiffKind::Same, "e"),
                seg(DiffKind::Missing, "r"),
                seg(DiffKind::Same, " Tisch"),
            ]
        );
    }

    #[test]
    fn empty_input() {
        let c = compare_typed("", "moves");
        assert_eq!(c.segments, vec![seg(DiffKind::Missing, "moves")]);
        let c = compare_typed("x", "");
        assert_eq!(c.segments, vec![seg(DiffKind::Extra, "x")]);
        assert!(compare_typed(" ", "").correct);
    }

    #[test]
    fn case_matters() {
        assert!(!compare_typed("o", "O").correct);
    }
}
