//! Edit note: each content part's HTML, the typed answer, and tags, as in
//! the web app's editor. ⌘↵ saves. Esc or Back leaves; with unsaved
//! changes the first Esc only warns.

use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::*;
use inza_core::NoteView;
use serde_json::{Map, Value};

use crate::app::mod_key;
use crate::state::AppState;
use crate::theme::{AppTheme, FONT_MONO};
use crate::ui::{self, Badge, Btn, Size};

actions!(edit, [Save]);

/// The editor asks to close (Back, or Esc after the guard).
pub struct LeaveEdit;

/// Content fields per note type, in DECK §8 order; `true` = required.
fn fields(note_type: &str) -> &'static [(&'static str, bool)] {
    match note_type {
        "prompt_response" => &[
            ("prompt", true),
            ("answer", true),
            ("hint", false),
            ("reverse", false),
            ("personal", false),
        ],
        "cloze" => &[("text", true), ("extra", false), ("personal", false)],
        _ => &[("prompt", false), ("extra", false), ("personal", false)],
    }
}

/// One content part (an item of a field's list).
struct Part {
    field: &'static str,
    index: usize,
    count: usize,
    label: Option<String>,
    required: bool,
    input: Entity<TextareaState>,
}

struct Form {
    view: NoteView,
    note_type: String,
    parts: Vec<Part>,
    typed: Option<Entity<InputState>>,
    tags: Entity<InputState>,
}

pub struct EditView {
    state: Entity<AppState>,
    focus: FocusHandle,
    key: String,
    /// `None` when the note could not be read.
    form: Option<Form>,
    error: Option<String>,
    /// Edits since the last save.
    dirty: bool,
    saved: bool,
    /// The learner was told that leaving drops the edits.
    warned: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<LeaveEdit> for EditView {}

impl EditView {
    pub fn new(
        state: Entity<AppState>,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let note = state.read(cx).store().note(key);
        let mut subs = Vec::new();
        let (form, error) = match note {
            Ok(view) => (Some(Self::form(view, &mut subs, window, cx)), None),
            Err(e) => (None, Some(e.to_string())),
        };
        EditView {
            state,
            focus: cx.focus_handle(),
            key: key.to_string(),
            form,
            error,
            dirty: false,
            saved: false,
            warned: false,
            _subs: subs,
        }
    }

    fn form(
        view: NoteView,
        subs: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Form {
        let json = serde_json::to_value(&view.note).unwrap_or(Value::Null);
        let note_type = json["type"].as_str().unwrap_or_default().to_string();
        let mut parts = Vec::new();
        for &(field, required) in fields(&note_type) {
            let list = json[field]
                .as_array()
                .cloned()
                .unwrap_or_else(|| vec![Value::Object(Map::new())]);
            let count = list.len();
            for (index, part) in list.into_iter().enumerate() {
                let html = part["html"].as_str().unwrap_or_default().to_string();
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(2, 12)
                        .default_value(html)
                });
                subs.push(cx.subscribe(&input, |this, _, ev, cx| this.on_input(ev, cx)));
                parts.push(Part {
                    field,
                    index,
                    count,
                    label: part["label"].as_str().map(str::to_string),
                    required,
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
        for input in typed.iter().chain([&tags]) {
            subs.push(cx.subscribe(input, |this, _, ev, cx| this.on_input(ev, cx)));
        }
        Form {
            view,
            note_type,
            parts,
            typed,
            tags,
        }
    }

    fn on_input(&mut self, ev: &InputEvent, cx: &mut Context<Self>) {
        if matches!(ev, InputEvent::Change) {
            self.dirty = true;
            self.saved = false;
            self.warned = false;
            cx.notify();
        }
    }

    /// Whether the editor may close now. With unsaved edits the first call
    /// warns and says no; the next one says yes.
    pub fn confirm_leave(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.dirty || self.warned {
            return true;
        }
        self.warned = true;
        cx.notify();
        false
    }

    /// The text field of the `i`th content part, for tests.
    #[cfg(test)]
    pub fn part_input(&self, i: usize) -> Entity<TextareaState> {
        self.form.as_ref().expect("a note").parts[i].input.clone()
    }

    #[cfg(test)]
    pub fn tags_input(&self) -> Entity<InputState> {
        self.form.as_ref().expect("a note").tags.clone()
    }

    #[cfg(test)]
    pub fn warned(&self) -> bool {
        self.warned
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The note as the fields describe it now.
    fn read_note(form: &Form, cx: &App) -> Result<inza_core::deck::Note, String> {
        let mut json = serde_json::to_value(&form.view.note).map_err(|e| e.to_string())?;
        for f in &form.parts {
            let html = f.input.read(cx).value().to_string();
            let mut list = json[f.field].as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                list.push(Value::Object(Map::new()));
            }
            if let Some(Value::Object(o)) = list.get_mut(f.index) {
                o.insert("html".into(), Value::String(html));
            }
            json[f.field] = Value::Array(list);
        }
        let Some(o) = json.as_object_mut() else {
            return Err("The note is not an object.".into());
        };
        // Parts left empty are removed; an optional field with no parts
        // goes away.
        for &(field, required) in fields(&form.note_type) {
            let kept: Vec<Value> = o
                .get(field)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|p| {
                    !p["html"].as_str().unwrap_or_default().trim().is_empty()
                        || p["media"].as_array().is_some_and(|m| !m.is_empty())
                })
                .cloned()
                .collect();
            if !required && kept.is_empty() {
                o.remove(field);
            } else if o.contains_key(field) {
                o.insert(field.to_string(), Value::Array(kept));
            }
        }
        if let Some(t) = &form.typed {
            let v = t.read(cx).value().trim().to_string();
            if v.is_empty() {
                o.remove("typed");
            } else {
                o.insert("typed".into(), Value::String(v));
            }
        }
        let tags = form
            .tags
            .read(cx)
            .value()
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|t| !t.is_empty())
            .map(|t| Value::String(t.to_string()))
            .collect();
        o.insert("tags".into(), Value::Array(tags));
        serde_json::from_value(json).map_err(|e| e.to_string())
    }

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.form else { return };
        let note = match Self::read_note(form, cx) {
            Ok(n) => n,
            Err(e) => {
                self.error = Some(format!("Inza could not save the note: {e}"));
                cx.notify();
                return;
            }
        };
        let r = {
            let mut store = self.state.read(cx).store();
            store
                .edit_note(&self.key, note, &form.view.assets, &Default::default())
                .and_then(|_| store.note(&self.key))
        };
        match r {
            Ok(view) => {
                if let Some(form) = &mut self.form {
                    form.view = view;
                }
                self.error = None;
                self.dirty = false;
                self.warned = false;
                self.saved = true;
                self.state.update(cx, |s, cx| s.changed(cx));
            }
            Err(e) => self.error = Some(format!("Inza could not save the note: {e}")),
        }
        cx.notify();
    }
}

impl Focusable for EditView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for EditView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let p = &p;
        let mut head = ui::page_head("Edit note", p);
        let mut col = div();
        if let Some(form) = &self.form {
            head = head.child(ui::badge(
                form.note_type.replace('_', " "),
                Badge::Neutral,
                p,
            ));
            col = col.child(head).child(ui::mono(
                format!("{} · {}", form.view.deck_id, form.view.note_id),
                p.ink3,
            ));
        } else {
            col = col.child(head);
        }
        if let Some(e) = &self.error {
            col = col.child(ui::error_notice(e.clone(), p));
        }
        if self.warned {
            col = col.child(ui::notice(Some(p.hard), p).child(ui::small(
                "You have unsaved changes. Press Esc again to leave without saving.",
                p,
            )));
        }
        if let Some(form) = &self.form {
            let labelled = |name: SharedString, notes: Vec<SharedString>, control: AnyElement| {
                let mut label = div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.0))
                    .child(ui::legend_ink(name, p));
                for n in notes {
                    label = label.child(ui::legend(n, p));
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(label)
                    .child(control)
            };
            let mut fields_col = div().flex().flex_col().gap(px(20.0));
            for f in &form.parts {
                let name = if f.count > 1 {
                    format!("{} [{}]", f.field, f.index)
                } else {
                    f.field.to_string()
                };
                let mut notes: Vec<SharedString> =
                    f.label.iter().map(|l| l.clone().into()).collect();
                if !f.required {
                    notes.push("optional".into());
                }
                let control = div()
                    .w_full()
                    .font_family(FONT_MONO)
                    .text_size(px(15.0))
                    .child(Textarea::new(&f.input))
                    .into_any_element();
                fields_col = fields_col.child(labelled(name.into(), notes, control));
            }
            if let Some(t) = &form.typed {
                fields_col = fields_col.child(labelled(
                    "typed".into(),
                    vec!["optional expected typed answer".into()],
                    div().w_full().child(Input::new(t)).into_any_element(),
                ));
            }
            fields_col = fields_col.child(labelled(
                "tags".into(),
                vec!["space separated, hierarchical with /".into()],
                div()
                    .w_full()
                    .child(Input::new(&form.tags))
                    .into_any_element(),
            ));
            col = col.child(fields_col).child(ui::small(
                "Fields are safe HTML (DECK §6). Media is kept as it is.",
                p,
            ));
        }
        let mut row = div().flex().items_center().gap(px(8.0));
        if self.form.is_some() {
            row = row.child(ui::hint_side(
                ui::button("save", "Save", Btn::Solid, Size::Md, p)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Save), cx)),
                mod_key("↵"),
                p,
            ));
        }
        row = row.child(
            ui::button("back", "Back", Btn::Ghost, Size::Md, p).on_click(cx.listener(
                |this, _, _, cx| {
                    if this.confirm_leave(cx) {
                        cx.emit(LeaveEdit);
                    }
                },
            )),
        );
        if self.saved {
            row = row.child(ui::meta("Saved", p).text_color(p.good_ink));
        }
        div()
            .key_context("Edit")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::save))
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(ui::page("edit", false, col.child(row)))
    }
}
