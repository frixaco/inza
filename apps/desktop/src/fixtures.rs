//! The shared card fixtures (`crates/render/fixtures/cards`), rendered with
//! inza-render. They are the cross-platform screenshot set.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use inza_render::{
    Card, Note, RenderOptions, Side, TypedComparison, card_variants, compare_typed, render_card,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    description: String,
    note: Note,
    #[serde(default)]
    options: Option<RenderOptions>,
}

pub struct Fixture {
    /// The file stem, such as `02-kaishi-watashi`.
    pub name: String,
    pub description: String,
    pub note: Note,
    pub options: RenderOptions,
    pub variants: Vec<String>,
}

impl Fixture {
    pub fn render(&self, variant: &str, side: Side) -> Option<Card> {
        render_card(&self.note, variant, side, &self.options).ok()
    }
}

/// `$INZA_FIXTURES`, else the fixtures of the render crate in this checkout.
pub fn fixtures_dir() -> PathBuf {
    match std::env::var_os("INZA_FIXTURES") {
        Some(dir) => PathBuf::from(dir),
        None => {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../crates/render/fixtures/cards")
        }
    }
}

/// Every fixture, sorted by name. Unreadable files are reported and skipped.
pub fn load() -> Vec<Fixture> {
    let dir = fixtures_dir();
    let mut paths: Vec<PathBuf> = match fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".json") && !n.ends_with(".expected.json"))
            })
            .collect(),
        Err(err) => {
            eprintln!("inza-desktop: cannot read {}: {err}", dir.display());
            Vec::new()
        }
    };
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let parsed = fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<FixtureFile>(&s).map_err(|e| e.to_string()));
        match parsed {
            Ok(file) => out.push(Fixture {
                name: path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string(),
                description: file.description,
                variants: card_variants(&file.note),
                note: file.note,
                options: file.options.unwrap_or_default(),
            }),
            Err(err) => eprintln!("inza-desktop: {}: {err}", path.display()),
        }
    }
    out
}

/// The text the gallery shows as typed on a back when the learner typed
/// nothing: the expected answer with one character dropped on even slots (a
/// typical slip, so the diff shows), and exactly right on odd slots.
pub fn demo_typed(expected: &str, slot: u32) -> String {
    let chars: Vec<char> = expected.chars().collect();
    if slot % 2 == 1 || chars.len() < 2 {
        return expected.to_string();
    }
    let drop = chars.len() / 2;
    chars
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != drop)
        .map(|(_, c)| c)
        .collect()
}

/// Comparisons for a back side, from what was typed on the front (`typed`,
/// by slot) or the demo text.
pub fn comparisons(card: &Card, typed: &HashMap<u32, String>) -> HashMap<u32, TypedComparison> {
    card.typed
        .iter()
        .filter_map(|slot| {
            let expected = slot.expected.as_deref()?;
            let text = typed
                .get(&slot.slot)
                .filter(|t| !t.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| demo_typed(expected, slot.slot));
            Some((slot.slot, compare_typed(&text, expected)))
        })
        .collect()
}
