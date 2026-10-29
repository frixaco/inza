//! Edit note: each content part's HTML, the typed answer, and tags, as in
//! the web app's editor. ⌘↵ saves, Esc goes back.

use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::*;
use inza_core::NoteView;
use serde_json::Value;

use crate::app::{InzaApp, Screen, mod_key, page, page_head};
use crate::theme::{FONT_MONO, Palette};
use crate::ui::{self, Badge, Btn, Size};

/// Content fields per note type, in DECK §8 order; `true` = required.
fn fields(note_type: &str) -> &'static [(&'static str, bool)] {
    match note_type {
        "prompt_response" => &[("prompt", true), ("answer", true), ("hint", false), ("reverse", false), ("personal", false)],
        "cloze" => &[("text", true), ("extra", false), ("personal", false)],
        _ => &[("prompt", false), ("extra", false), ("personal", false)],
    }
}

pub struct PartField {
    pub field: &'static str,
    pub index: usize,
    pub count: usize,
    pub label: Option<String>,
    pub required: bool,
    pub input: Entity<TextareaState>,
}

pub struct EditState {
    pub key: String,
    pub view: NoteView,
    pub note_type: String,
    pub parts: Vec<PartField>,
    pub typed: Option<Entity<InputState>>,
    pub tags: Entity<InputState>,
    pub error: Option<String>,
    pub saved: bool,
    pub back_to: Screen,
}

impl InzaApp {
    pub fn open_edit(&mut self, key: String, back_to: Screen, window: &mut Window, cx: &mut Context<Self>) {
        let note = self.store().note(&key);
        let view = match note {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let json = serde_json::to_value(&view.note).unwrap_or(Value::Null);
        let note_type = json["type"].as_str().unwrap_or_default().to_string();
        let mut parts = Vec::new();
        for (field, required) in fields(&note_type) {
            let list = json[*field].as_array().cloned().unwrap_or_else(|| vec![Value::Object(Default::default())]);
            let count = list.len();
            for (index, part) in list.into_iter().enumerate() {
                let html = part["html"].as_str().unwrap_or_default().to_string();
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(2, 12)
                        .default_value(html)
                });
                parts.push(PartField {
                    field,
                    index,
                    count,
                    label: part["label"].as_str().map(str::to_string),
                    required: *required,
                    input,
                });
            }
        }
        let typed = (note_type == "prompt_response").then(|| {
            let v = json["typed"].as_str().unwrap_or_default().to_string();
            cx.new(|cx| InputState::new(window, cx).default_value(v))
        });
        let tags_text = view.note.tags.join(" ");
        let tags = cx.new(|cx| InputState::new(window, cx).default_value(tags_text));
        self.edit = Some(EditState {
            key,
            view,
            note_type,
            parts,
            typed,
            tags,
            error: None,
            saved: false,
            back_to,
        });
        self.screen = Screen::Edit;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        let Some(ed) = &mut self.edit else { return };
        let mut json = serde_json::to_value(&ed.view.note).unwrap_or(Value::Null);
        for f in &ed.parts {
            let html = f.input.read(cx).value().to_string();
            let list = json[f.field].as_array().cloned().unwrap_or_default();
            let mut list = if list.is_empty() { vec![Value::Object(Default::default())] } else { list };
            if let Some(Value::Object(o)) = list.get_mut(f.index) {
                o.insert("html".into(), Value::String(html));
            }
            json[f.field] = Value::Array(list);
        }
        // Optional fields left empty are removed.
        for (field, required) in fields(&ed.note_type) {
            let kept: Vec<Value> = json[*field]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|p| {
                    !p["html"].as_str().unwrap_or_default().trim().is_empty()
                        || p["media"].as_array().is_some_and(|m| !m.is_empty())
                })
                .collect();
            if let Some(o) = json.as_object_mut() {
                if !required && kept.is_empty() {
                    o.remove(*field);
                } else if o.contains_key(*field) {
                    o.insert(field.to_string(), Value::Array(kept));
                }
            }
        }
        if let (Some(t), Some(o)) = (&ed.typed, json.as_object_mut()) {
            let v = t.read(cx).value().trim().to_string();
            if v.is_empty() {
                o.remove("typed");
            } else {
                o.insert("typed".into(), Value::String(v));
            }
        }
        let tags: Vec<Value> = ed
            .tags
            .read(cx)
            .value()
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|t| !t.is_empty())
            .map(|t| Value::String(t.to_string()))
            .collect();
        json["tags"] = Value::Array(tags);
        let note = match serde_json::from_value(json) {
            Ok(n) => n,
            Err(e) => {
                ed.error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let key = ed.key.clone();
        let assets = ed.view.assets.clone();
        let r = self
            .store
            .lock()
            .unwrap()
            .edit_note(&key, note, &assets, &Default::default());
        let Some(ed) = &mut self.edit else { return };
        match r {
            Ok(_) => {
                ed.error = None;
                ed.saved = true;
                if let Ok(v) = self.store.lock().unwrap().note(&key) {
                    ed.view = v;
                }
                self.changed(cx);
            }
            Err(e) => ed.error = Some(e.to_string()),
        }
        cx.notify();
    }

    pub fn leave_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.edit.as_ref().map_or(Screen::Decks, |e| e.back_to);
        self.edit = None;
        self.go(back, window, cx);
        if back == Screen::Study {
            self.study_refresh_card(window, cx);
        }
    }

    pub fn render_edit(&self, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let Some(ed) = &self.edit else {
            return page("edit", false, div().child(ui::body("No note.", p)));
        };
        let mut col = div().child(
            page_head("Edit note", p).child(ui::badge(ed.note_type.replace('_', " "), Badge::Neutral, p)),
        );
        col = col.child(ui::mono(format!("{} · {}", ed.view.deck_id, ed.view.note_id), p.ink3));
        if let Some(e) = &ed.error {
            col = col.child(ui::notice(Some(p.again), p).child(ui::error_text(e.clone(), p)));
        }
        let field_box = |input: &Entity<TextareaState>| {
            div()
                .w_full()
                .font_family(FONT_MONO)
                .text_size(px(15.0))
                .child(Textarea::new(input))
        };
        let mut fields_col = div().flex().flex_col().gap(px(20.0));
        for f in &ed.parts {
            let mut label = div().flex().items_baseline().gap(px(8.0)).child(ui::legend_ink(
                if f.count > 1 { format!("{} [{}]", f.field, f.index) } else { f.field.to_string() },
                p,
            ));
            if let Some(l) = &f.label {
                label = label.child(ui::legend(l.clone(), p));
            }
            if !f.required {
                label = label.child(ui::legend("optional", p));
            }
            fields_col = fields_col.child(
                div().flex().flex_col().gap(px(6.0)).child(label).child(field_box(&f.input)),
            );
        }
        if let Some(t) = &ed.typed {
            fields_col = fields_col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(ui::legend_ink("typed", p))
                            .child(ui::legend("optional expected typed answer", p)),
                    )
                    .child(div().w_full().child(Input::new(t))),
            );
        }
        fields_col = fields_col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(ui::legend_ink("tags", p))
                        .child(ui::legend("space separated, hierarchical with /", p)),
                )
                .child(div().w_full().child(Input::new(&ed.tags))),
        );
        col = col.child(fields_col);
        col = col.child(ui::small("Fields are safe HTML (DECK §6). Media is kept as it is.", p));
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(ui::hint_side(
                ui::button("save", "Save", Btn::Solid, Size::Md, p)
                    .on_click(cx.listener(|this, _, window, cx| this.save_edit(window, cx))),
                mod_key("↵"),
                p,
            ))
            .child(
                ui::button("back", "Back", Btn::Ghost, Size::Md, p)
                    .on_click(cx.listener(|this, _, window, cx| this.leave_edit(window, cx))),
            );
        if ed.saved {
            row = row.child(ui::meta("Saved", p).text_color(p.good_ink));
        }
        col = col.child(row);
        page("edit", false, col)
    }
}
