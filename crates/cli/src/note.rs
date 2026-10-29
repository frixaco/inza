//! `inza note` and `inza tags`.

use std::collections::BTreeMap;

use inza_core::{CardChanges, CardRecordView, NoteView, RecordStatus, deck as format};
use serde::Serialize;
use serde_json::{Value, json};

use crate::Ctx;
use crate::cli::{NoteCmd, TagsCmd};
use crate::error::{Error, Result};
use crate::note_input::Source;
use crate::text::{card_changes, count, table, truncate};

#[derive(Serialize)]
struct Changed<'a> {
    key: &'a str,
    cards: CardChanges,
}

pub fn run(cx: &mut Ctx, c: NoteCmd) -> Result {
    match c {
        NoteCmd::Add {
            deck,
            file,
            note,
            assets_dir,
        } => {
            let src = Source::read(file.as_deref(), note, assets_dir)?;
            let n = src.parse()?;
            let mut s = cx.store()?;
            s.deck(&deck)?;
            let assets = src.assets(&mut s, &deck, &n)?;
            let key = s.create_note(&deck, n, &assets)?;
            let cards = s.note_cards(&key)?;
            #[derive(Serialize)]
            struct Added {
                key: String,
                cards: Vec<String>,
            }
            let added = Added {
                key,
                cards: cards.into_iter().map(|c| c.id).collect(),
            };
            cx.out.emit(&added, |_| {
                format!(
                    "Added {} ({}).",
                    added.key,
                    count(added.cards.len(), "card")
                )
            });
        }
        NoteCmd::Edit {
            key,
            file,
            note,
            set,
            assets_dir,
        } => {
            let mut s = cx.store()?;
            let current = s.note(&key)?;
            let (n, src) = if set.is_empty() {
                let src = Source::read(file.as_deref(), note, assets_dir)?;
                let n = src.parse()?;
                if !n.id.is_empty() && n.id != current.note_id {
                    return Err(Error::usage(format!(
                        "the note's ID is `{}`; a note with another ID is a new note (`inza note add`)",
                        current.note_id
                    )));
                }
                (n, Some(src))
            } else {
                (set_fields(&current.note, &set)?, None)
            };
            let assets = match &src {
                Some(src) => src.assets(&mut s, &current.deck_id, &n)?,
                None => Default::default(),
            };
            let cards = s.edit_note(&key, n, &assets, &BTreeMap::new())?;
            cx.out.emit(
                &Changed {
                    key: &key,
                    cards: cards.clone(),
                },
                |_| format!("Changed {key}.{}", card_changes(&cards)),
            );
        }
        NoteCmd::Show { key } => {
            let s = cx.store()?;
            let n = s.note(&key)?;
            let cards = s.note_cards(&key)?;
            #[derive(Serialize)]
            struct Shown<'a> {
                #[serde(flatten)]
                note: &'a NoteView,
                cards: &'a [CardRecordView],
            }
            cx.out.emit(
                &Shown {
                    note: &n,
                    cards: &cards,
                },
                |a| {
                    let yaml = format::write_note_file(
                        std::slice::from_ref(&n.note),
                        &format::WriteOptions {
                            include_personal: true,
                        },
                    );
                    let mut head = format!("# {}", n.key);
                    if n.status != RecordStatus::Live {
                        head.push_str(&format!(" ({})", status_name(n.status)));
                    }
                    let ids: Vec<&str> = cards.iter().map(|c| c.id.as_str()).collect();
                    format!(
                        "{}\n# cards: {}\n{}",
                        a.dim(&head),
                        ids.join(" "),
                        yaml.trim_end()
                    )
                },
            );
        }
        NoteCmd::List {
            deck,
            tag,
            archived,
        } => {
            let s = cx.store()?;
            s.deck(&deck)?;
            let notes: Vec<NoteView> = s
                .deck_notes(&deck, archived)?
                .into_iter()
                .filter(|n| tag.as_ref().is_none_or(|t| has_tag(&n.note.tags, t)))
                .collect();
            cx.out.emit(&notes, |a| {
                if notes.is_empty() {
                    return "No notes.".into();
                }
                let rows: Vec<Vec<String>> = notes
                    .iter()
                    .map(|n| {
                        let mut what = truncate(&summary(&n.note), 60);
                        if n.status != RecordStatus::Live {
                            what = format!("{what} ({})", status_name(n.status));
                        }
                        vec![
                            n.note_id.clone(),
                            n.note.note_type().as_str().to_string(),
                            what,
                            n.note.tags.join(" "),
                        ]
                    })
                    .collect();
                table(&["NOTE", "TYPE", "CONTENT", "TAGS"], &rows, a)
            });
        }
        NoteCmd::Delete { keys } => each_note(cx, &keys, "Deleted", |s, k| s.delete_note(k))?,
        NoteCmd::Archive { keys } => each_note(cx, &keys, "Archived", |s, k| s.archive_note(k))?,
        NoteCmd::Restore { keys } => each_note(cx, &keys, "Restored", |s, k| s.restore_note(k))?,
    }
    Ok(())
}

/// Runs one change per note. Each is its own commit, so an error stops at
/// that note and the notes before it stay changed; the output says which.
fn each_note(
    cx: &mut Ctx,
    keys: &[String],
    verb: &str,
    f: impl Fn(&mut inza_core::Store, &str) -> inza_core::Result<CardChanges>,
) -> Result {
    let mut s = cx.store()?;
    let mut done = Vec::new();
    for k in keys {
        match f(&mut s, k) {
            Ok(cards) => done.push(Changed { key: k, cards }),
            Err(e) if done.is_empty() => return Err(e.into()),
            Err(e) => {
                let ok: Vec<&str> = done.iter().map(|d| d.key).collect();
                return Err(Error::from(e).context(format!("{verb} {} before this", ok.join(", "))));
            }
        }
    }
    cx.out.emit(&done, |_| {
        done.iter()
            .map(|d| format!("{verb} {}.{}", d.key, card_changes(&d.cards)))
            .collect::<Vec<_>>()
            .join("\n")
    });
    Ok(())
}

/// Replaces top-level fields (`--set FIELD=VALUE`; an empty value removes
/// the field). VALUE is JSON when it parses as JSON, except a number, which
/// is text. The result goes through the deck parser like a note given as
/// text, so short forms work and problems read the same.
pub fn set_fields(note: &format::Note, set: &[String]) -> Result<format::Note> {
    let mut v = serde_json::to_value(note).expect("a note serializes");
    let obj = v.as_object_mut().expect("a note is an object");
    for kv in set {
        let (k, val) = kv
            .split_once('=')
            .filter(|(k, _)| !k.trim().is_empty())
            .ok_or_else(|| Error::usage(format!("--set {kv}: use FIELD=VALUE")))?;
        if k == "id" || k == "type" {
            return Err(Error::usage(format!(
                "--set cannot change `{k}`; give the whole note instead"
            )));
        }
        // No top-level note field is a number, so `answer=42` is text.
        let val = match serde_json::from_str(val) {
            Ok(Value::Number(_)) | Err(_) => Value::String(val.to_string()),
            Ok(v) => v,
        };
        if val.is_null() || val == json!("") {
            obj.remove(k);
        } else {
            obj.insert(k.to_string(), val);
        }
    }
    let mut n = Source {
        text: v.to_string(),
        name: "--set".into(),
        dir: ".".into(),
    }
    .parse()
    .map_err(|mut e| {
        // Positions would point into JSON the user never wrote.
        for p in &mut e.problems {
            p.line = None;
            p.column = None;
        }
        e
    })?;
    n.id.clone_from(&note.id);
    Ok(n)
}

fn has_tag(tags: &[String], t: &str) -> bool {
    tags.iter()
        .any(|x| x == t || x.strip_prefix(t).is_some_and(|rest| rest.starts_with('/')))
}

pub fn status_name(s: RecordStatus) -> &'static str {
    match s {
        RecordStatus::Live => "live",
        RecordStatus::Archived => "archived",
        RecordStatus::Deleted => "deleted",
    }
}

/// The first text of a note, for lists: its prompt, cloze text, or image.
fn summary(n: &format::Note) -> String {
    let content = |c: &format::Content| {
        let html: Vec<&str> = c.iter().filter_map(|p| p.html.as_deref()).collect();
        plain(&html.join(" "))
    };
    match &n.body {
        format::NoteBody::PromptResponse(p) => content(&p.prompt),
        format::NoteBody::Cloze(c) => content(&c.text),
        format::NoteBody::Occlusion(o) => match &o.prompt {
            Some(p) => content(p),
            None => format!("[image: {}]", o.image.alt),
        },
    }
}

/// HTML as one line of text: tags removed, the common entities decoded,
/// whitespace collapsed.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    if out.contains('&') {
        out = out
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&nbsp;", " ")
            .replace("&amp;", "&");
    }
    let mut one = String::with_capacity(out.len());
    for w in out.split_whitespace() {
        if !one.is_empty() {
            one.push(' ');
        }
        one.push_str(w);
    }
    one
}

// ---- tags ----

pub fn tags(cx: &mut Ctx, c: Option<TagsCmd>) -> Result {
    let mut s = cx.store()?;
    match c.unwrap_or(TagsCmd::List) {
        TagsCmd::List => {
            #[derive(Serialize)]
            struct Tag {
                tag: String,
                notes: u32,
            }
            let tags: Vec<Tag> = s
                .tags()?
                .into_iter()
                .map(|(tag, notes)| Tag { tag, notes })
                .collect();
            cx.out.emit(&tags, |a| {
                if tags.is_empty() {
                    return "No tags.".into();
                }
                let rows: Vec<Vec<String>> = tags
                    .iter()
                    .map(|t| vec![t.tag.clone(), t.notes.to_string()])
                    .collect();
                table(&["TAG", "NOTES"], &rows, a)
            });
        }
        TagsCmd::Add { notes, tags } => {
            s.change_tags(&notes, &tags, &[])?;
            cx.out.emit(&json!({ "notes": notes, "added": tags }), |_| {
                format!(
                    "Added {} to {}.",
                    tags.join(", "),
                    count(notes.len(), "note")
                )
            });
        }
        TagsCmd::Remove { notes, tags } => {
            s.change_tags(&notes, &[], &tags)?;
            cx.out
                .emit(&json!({ "notes": notes, "removed": tags }), |_| {
                    format!(
                        "Removed {} from {}.",
                        tags.join(", "),
                        count(notes.len(), "note")
                    )
                });
        }
        TagsCmd::Rename { from, to } => {
            let n = s.rename_tag(&from, &to)?;
            cx.out
                .emit(&json!({ "from": from, "to": to, "notes": n }), |_| {
                    format!("Renamed {from} to {to} on {}.", count(n, "note"))
                });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_filter_includes_children_only() {
        let tags = vec!["jlpt/n5".to_string(), "verbs".to_string()];
        assert!(has_tag(&tags, "jlpt"));
        assert!(has_tag(&tags, "jlpt/n5"));
        assert!(!has_tag(&tags, "jl"));
        assert!(!has_tag(&tags, "verb"));
    }

    #[test]
    fn summaries_are_plain_text() {
        assert_eq!(
            plain("<p>Does <code>&amp;mut</code>\n work?</p>"),
            "Does &mut work?"
        );
    }

    #[test]
    fn set_replaces_and_removes_fields() {
        let note = Source {
            text: "{id: ox, type: prompt_response, prompt: P, answer: A, hint: H}".into(),
            name: "test".into(),
            dir: ".".into(),
        }
        .parse()
        .unwrap();
        let n = set_fields(
            &note,
            &[
                "answer=O (8)".into(),
                "hint=".into(),
                "tags=[\"a\", \"b\"]".into(),
            ],
        )
        .unwrap();
        let v = serde_json::to_value(&n).unwrap();
        assert_eq!(v["answer"], json!([{"html": "O (8)"}]));
        assert!(v.get("hint").is_none());
        assert_eq!(v["tags"], json!(["a", "b"]));
        assert_eq!(n.id, "ox");
        assert!(set_fields(&note, &["id=x".into()]).is_err());
        // A number is text: no top-level field is a number.
        let n = set_fields(&note, &["answer=-2".into(), "prompt=42".into()]).unwrap();
        let v = serde_json::to_value(&n).unwrap();
        assert_eq!(
            (&v["answer"][0]["html"], &v["prompt"][0]["html"]),
            (&json!("-2"), &json!("42"))
        );
        assert_eq!(set_fields(&note, &["=x".into()]).unwrap_err().kind, "usage");
        // The result is validated like any note.
        let e = set_fields(&note, &["answer=<div class=\"x\">A</div>".into()]).unwrap_err();
        assert_eq!(e.kind, "deck");
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    fn note() -> format::Note {
        Source {
            text: "{id: ox, type: prompt_response, prompt: P, answer: A}".into(),
            name: "test".into(),
            dir: ".".into(),
        }
        .parse()
        .unwrap()
    }

    proptest! {
        /// Any FIELD=VALUE gives a valid note or an error; the note's ID
        /// and type never change.
        #[test]
        fn set_never_changes_the_id_or_type(kvs in proptest::collection::vec(".{0,30}", 1..4)) {
            let n = note();
            if let Ok(m) = set_fields(&n, &kvs) {
                prop_assert_eq!(&m.id, &n.id);
                prop_assert_eq!(m.note_type(), n.note_type());
            }
        }

        /// Plain text, numbers included, is the field's text.
        #[test]
        fn set_text_is_the_html(v in "[a-zA-Z0-9 .,!?-]{0,30}[a-zA-Z0-9]") {
            let m = set_fields(&note(), &[format!("answer={v}")]).unwrap();
            let j = serde_json::to_value(&m).unwrap();
            prop_assert_eq!(&j["answer"], &json!([{"html": v}]));
        }

        #[test]
        fn set_needs_a_field_name(k in "[ \t]*", v in ".{0,10}") {
            let e = set_fields(&note(), &[format!("{k}={v}")]).unwrap_err();
            prop_assert_eq!(e.kind, "usage");
        }
    }
}
