//! The starter deck for `inza deck new`.

use crate::model::Files;

const DECK_YAML: &str = include_str!("../templates/starter/deck.yaml");
const NOTES_YAML: &str = include_str!("../templates/starter/notes/examples.yaml");
const SHAPES_PNG: &[u8] = include_bytes!("../templates/starter/assets/images/shapes.png");

fn yaml_text(s: &str) -> String {
    // Always double-quote so any title or ID stays text.
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A starter deck with one example of each note type: `deck.yaml`,
/// `notes/examples.yaml`, and the occlusion image. `id` should be
/// `author/name`. The result is valid when `id` is a valid ID and `title`
/// is non-blank.
pub fn starter_deck(id: &str, title: &str) -> Files {
    let mut files = Files::new();
    let deck = DECK_YAML
        .replace("{{id}}", &yaml_text(id))
        .replace("{{title}}", &yaml_text(title));
    files.insert("deck.yaml".into(), deck.into_bytes());
    files.insert("notes/examples.yaml".into(), NOTES_YAML.as_bytes().to_vec());
    files.insert("assets/images/shapes.png".into(), SHAPES_PNG.to_vec());
    files
}
