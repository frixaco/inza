//! Edit note: each content part's HTML, the typed answer, and tags, as in
//! the web app's editor. ⌘↵ saves. Esc or Back leaves; with unsaved
//! changes the first Esc only warns. Below: a switch per card (suspend),
//! and Archive or Delete. An archived note is read-only until it is
//! restored.

use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use inza_core::{CardChanges, CardRecordView, Error, NoteView, RecordStatus};
use serde_json::{Map, Value};

use crate::app::{Navigate, Route, mod_key};
use crate::format;
use crate::state::AppState;
use crate::theme::{AppTheme, FONT_MONO, Palette};
use crate::ui::{self, Badge, Btn, Size};

actions!(edit, [Save]);

/// The editor asks to close (Back, or Esc after the guard).
pub struct LeaveEdit;

/// A content field: its name in the note, its label, and what it is for.
struct FieldSpec {
    field: &'static str,
    label: &'static str,
    hint: Option<&'static str>,
    required: bool,
}

const fn spec(
    field: &'static str,
    label: &'static str,
    hint: Option<&'static str>,
    required: bool,
) -> FieldSpec {
    FieldSpec {
        field,
        label,
        hint,
        required,
    }
}

const PERSONAL: FieldSpec = spec(
    "personal",
    "Personal notes",
    Some("Your own notes, shown last on the back"),
    false,
);
const EXTRA: FieldSpec = spec("extra", "Extra", Some("Shown on the back"), false);

const PROMPT_RESPONSE: [FieldSpec; 5] = [
    spec("prompt", "Prompt", None, true),
    spec("answer", "Answer", None, true),
    spec(
        "hint",
        "Hint",
        Some("Shown before the answer when you ask for it"),
        false,
    ),
    spec(
        "reverse",
        "Reverse card",
        Some("Adds a card that asks the other way: this text on its front"),
        false,
    ),
    PERSONAL,
];
const CLOZE: [FieldSpec; 3] = [
    spec(
        "text",
        "Text",
        Some("Select words and choose Make cloze to hide them"),
        true,
    ),
    EXTRA,
    PERSONAL,
];
const OCCLUSION: [FieldSpec; 3] = [spec("prompt", "Prompt", None, false), EXTRA, PERSONAL];

/// The content fields of each note type, in DECK §8 order (as on web).
fn fields(note_type: &str) -> &'static [FieldSpec] {
    match note_type {
        "prompt_response" => &PROMPT_RESPONSE,
        "cloze" => &CLOZE,
        _ => &OCCLUSION,
    }
}

fn type_name(note_type: &str) -> String {
    match note_type {
        "prompt_response" => "Prompt and answer".into(),
        "cloze" => "Cloze".into(),
        "occlusion" => "Image occlusion".into(),
        t => t.replace('_', " "),
    }
}

/// A card's name in the Cards section.
fn variant_name(note_type: &str, variant: &str) -> String {
    match note_type {
        "prompt_response" if variant == "reverse" => "Reverse card".into(),
        "prompt_response" => "Forward card".into(),
        "cloze" => format!("Cloze {variant}"),
        _ => format!("Mask {variant}"),
    }
}

/// The colors a deck may use (DECK §6 Color).
const COLORS: [&str; 7] = ["red", "orange", "yellow", "green", "blue", "purple", "gray"];

/// The next unused cloze ID of a note: `c3` after `c1` and `c2`. IDs are
/// never renumbered (DECK §10), so a new cloze does not take the history
/// of another one.
fn next_cloze_id<'a>(html: impl IntoIterator<Item = &'a str>) -> String {
    let mut max = 0;
    for h in html {
        for (i, _) in h.match_indices("data-cloze") {
            let rest = h[i + "data-cloze".len()..].trim_start();
            let Some(rest) = rest.strip_prefix('=') else {
                continue;
            };
            let rest = rest.trim_start().trim_start_matches(['"', '\'']);
            if let Some(n) = rest.strip_prefix('c') {
                let digits: String = n.chars().take_while(char::is_ascii_digit).collect();
                max = max.max(digits.parse::<u32>().unwrap_or(0));
            }
        }
    }
    format!("c{}", max + 1)
}

/// What a save did to the cards, as on web.
fn saved_text(ch: &CardChanges) -> String {
    let said: Vec<String> = [
        (ch.new.len(), "new card", "new cards"),
        (ch.restored.len(), "restored", "restored"),
        (
            ch.archived.len(),
            "archived with its history",
            "archived with their history",
        ),
        (ch.deleted.len(), "removed", "removed"),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, one, many)| {
        format!(
            "{} {}",
            format::number(n as u32),
            if n == 1 { one } else { many }
        )
    })
    .collect();
    if said.is_empty() {
        "Saved.".into()
    } else {
        format!("Saved: {}.", said.join(", "))
    }
}

/// One content part (an item of a field's list).
struct Part {
    spec: &'static FieldSpec,
    index: usize,
    count: usize,
    label: Option<String>,
    /// The part has media; it is kept as it is.
    media: usize,
    input: Entity<TextareaState>,
}

struct Form {
    view: NoteView,
    note_type: String,
    parts: Vec<Part>,
    typed: Option<Entity<InputState>>,
    tags: Entity<InputState>,
    cards: Vec<CardRecordView>,
}

impl Form {
    fn archived(&self) -> bool {
        self.view.status == RecordStatus::Archived
    }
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
    /// What the last save did.
    result: Option<String>,
    /// The learner was told that leaving drops the edits.
    warned: bool,
    /// Delete was pressed once: the next press deletes.
    armed: bool,
    /// The part whose Color menu is open.
    color_menu: Option<usize>,
    disarm: Task<()>,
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
        let mut view = EditView {
            state,
            focus: cx.focus_handle(),
            key: key.to_string(),
            form: None,
            error: None,
            dirty: false,
            result: None,
            warned: false,
            armed: false,
            color_menu: None,
            disarm: Task::ready(()),
            _subs: Vec::new(),
        };
        view.load(window, cx);
        view
    }

    /// Reads the note and its cards again, and makes the fields anew.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = {
            let store = self.state.read(cx).store();
            store
                .note(&self.key)
                .and_then(|n| Ok((n, store.note_cards(&self.key)?)))
        };
        self._subs.clear();
        self.dirty = false;
        self.warned = false;
        match read {
            Ok((view, _)) if view.status == RecordStatus::Deleted => {
                self.form = None;
                self.error = Some(
                    "This note does not exist any more. A later import of its deck does not add it back without asking."
                        .into(),
                );
            }
            Ok((view, cards)) => {
                self.form = Some(self.form(view, cards, window, cx));
            }
            Err(Error::NotFound(_)) => {
                self.form = None;
                self.error = Some("This note does not exist any more.".into());
            }
            Err(e) => {
                self.form = None;
                self.error = Some(self.state.read(cx).problem("read the note", &e));
            }
        }
        cx.notify();
    }

    fn form(
        &mut self,
        view: NoteView,
        cards: Vec<CardRecordView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Form {
        let json = serde_json::to_value(&view.note).unwrap_or(Value::Null);
        let note_type = json["type"].as_str().unwrap_or_default().to_string();
        let readonly = view.status == RecordStatus::Archived;
        let mut parts = Vec::new();
        for spec in fields(&note_type) {
            let list = json[spec.field]
                .as_array()
                .cloned()
                .unwrap_or_else(|| vec![Value::Object(Map::new())]);
            let count = list.len();
            for (index, part) in list.into_iter().enumerate() {
                let html = part["html"].as_str().unwrap_or_default().to_string();
                let media = part["media"].as_array().map_or(0, Vec::len);
                // An archived note shows only what it has.
                if readonly && !spec.required && html.trim().is_empty() && media == 0 {
                    continue;
                }
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(2, 12)
                        .default_value(html)
                });
                self._subs
                    .push(cx.subscribe(&input, |this, _, ev, cx| this.on_input(ev, cx)));
                parts.push(Part {
                    spec,
                    index,
                    count,
                    label: part["label"].as_str().map(str::to_string),
                    media,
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
            self._subs
                .push(cx.subscribe(input, |this, _, ev, cx| this.on_input(ev, cx)));
        }
        Form {
            view,
            note_type,
            parts,
            typed,
            tags,
            cards,
        }
    }

    fn on_input(&mut self, ev: &InputEvent, cx: &mut Context<Self>) {
        if matches!(ev, InputEvent::Change) {
            self.dirty = true;
            self.result = None;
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

    #[cfg(test)]
    pub fn result(&self) -> Option<&str> {
        self.result.as_deref()
    }

    /// The note as the fields describe it now.
    fn read_note(form: &Form, cx: &App) -> Result<inza_core::deck::Note, String> {
        let mut json = serde_json::to_value(&form.view.note).map_err(|e| e.to_string())?;
        for f in &form.parts {
            let html = f.input.read(cx).value().to_string();
            let mut list = json[f.spec.field].as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                list.push(Value::Object(Map::new()));
            }
            if let Some(Value::Object(o)) = list.get_mut(f.index) {
                o.insert("html".into(), Value::String(html));
            }
            json[f.spec.field] = Value::Array(list);
        }
        let Some(o) = json.as_object_mut() else {
            return Err("The note is not an object.".into());
        };
        // Parts left empty are removed; an optional field with no parts
        // goes away.
        for spec in fields(&form.note_type) {
            let kept: Vec<Value> = o
                .get(spec.field)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|p| {
                    !p["html"].as_str().unwrap_or_default().trim().is_empty()
                        || p["media"].as_array().is_some_and(|m| !m.is_empty())
                })
                .cloned()
                .collect();
            if !spec.required && kept.is_empty() {
                o.remove(spec.field);
            } else if o.contains_key(spec.field) {
                o.insert(spec.field.to_string(), Value::Array(kept));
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
        let Some(form) = self.form.as_ref().filter(|f| !f.archived()) else {
            return;
        };
        if !self.dirty {
            return;
        }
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
                .and_then(|ch| Ok((ch, store.note(&self.key)?, store.note_cards(&self.key)?)))
        };
        match r {
            Ok((changes, view, cards)) => {
                if let Some(form) = &mut self.form {
                    form.view = view;
                    form.cards = cards;
                }
                self.error = None;
                self.dirty = false;
                self.warned = false;
                self.result = Some(saved_text(&changes));
                self.state.update(cx, |s, cx| s.changed(cx));
            }
            Err(e) => self.error = Some(self.state.read(cx).problem("save the note", &e)),
        }
        cx.notify();
    }

    /// Archives or restores the note (DECK §11: archived cards keep their
    /// identity, schedule and history).
    fn set_archived(&mut self, archive: bool, window: &mut Window, cx: &mut Context<Self>) {
        let r = {
            let mut store = self.state.read(cx).store();
            if archive {
                store.archive_note(&self.key)
            } else {
                store.restore_note(&self.key)
            }
        };
        match r {
            Ok(_) => {
                self.result = None;
                self.error = None;
                self.state.update(cx, |s, cx| s.changed(cx));
                self.load(window, cx);
            }
            Err(e) => {
                let what = if archive {
                    "archive the note"
                } else {
                    "restore the note"
                };
                self.error = Some(self.state.read(cx).problem(what, &e));
                cx.notify();
            }
        }
    }

    /// The first press asks once more (design system B.1); the next one,
    /// within 4 seconds, deletes and leaves.
    fn delete(&mut self, cx: &mut Context<Self>) {
        if !self.armed {
            self.armed = true;
            let timer = cx.background_executor().timer(Duration::from_secs(4));
            self.disarm = cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| {
                    this.armed = false;
                    cx.notify();
                })
                .ok();
            });
            cx.notify();
            return;
        }
        self.armed = false;
        let r = self.state.read(cx).store().delete_note(&self.key);
        match r {
            Ok(_) => {
                self.dirty = false;
                self.state.update(cx, |s, cx| s.changed(cx));
                cx.emit(LeaveEdit);
            }
            Err(e) => {
                self.error = Some(self.state.read(cx).problem("delete the note", &e));
                cx.notify();
            }
        }
    }

    fn set_suspended(&mut self, card: String, suspend: bool, cx: &mut Context<Self>) {
        let r = {
            let mut store = self.state.read(cx).store();
            store
                .suspend(std::slice::from_ref(&card), suspend)
                .and_then(|()| store.note_cards(&self.key))
        };
        match r {
            Ok(cards) => {
                if let Some(form) = &mut self.form {
                    form.cards = cards;
                }
                self.state.update(cx, |s, cx| s.changed(cx));
            }
            Err(e) => self.error = Some(self.state.read(cx).problem("change the card", &e)),
        }
        cx.notify();
    }

    /// Wraps the selected text of a cloze text part in a new cloze
    /// (DECK §11 Authoring help), so the learner does not write markup.
    fn make_cloze(&mut self, part: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.form else { return };
        let texts: Vec<String> = form
            .parts
            .iter()
            .filter(|p| p.spec.field == "text")
            .map(|p| p.input.read(cx).value().to_string())
            .collect();
        let open = format!(
            "<span data-cloze=\"{}\">",
            next_cloze_id(texts.iter().map(String::as_str))
        );
        self.wrap_selection(part, &open, "Select the words to hide first.", window, cx);
    }

    /// Wraps the selected text of a part in `open`…`</span>`; with no
    /// selection, `empty` says what to do.
    fn wrap_selection(
        &mut self,
        part: usize,
        open: &str,
        empty: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &self.form else { return };
        let input = form.parts[part].input.clone();
        let range = input.read(cx).selected_range();
        if range.is_empty() {
            self.error = Some(empty.into());
            cx.notify();
            return;
        }
        let value = input.read(cx).value().to_string();
        let html = format!(
            "{}{open}{}</span>{}",
            &value[..range.start],
            &value[range.clone()],
            &value[range.end..]
        );
        self.error = None;
        input.update(cx, |i, cx| {
            i.replace_all(html, window, cx);
            i.set_selected_range(range.start + open.len()..range.end + open.len(), cx);
            i.focus(window, cx);
        });
    }

    /// The Color tool of a part: the seven deck colors (DECK §6 Color).
    fn color_tool(&self, part: usize, p: &Palette, cx: &mut Context<Self>) -> Div {
        let options = COLORS
            .iter()
            .map(|&c| {
                let handler: ui::OnClick =
                    Box::new(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.color_menu = None;
                        this.wrap_selection(
                            part,
                            &format!("<span style=\"color: {c}\">"),
                            "Select the words to color first.",
                            window,
                            cx,
                        );
                    }));
                (SharedString::from(c), false, handler)
            })
            .collect();
        ui::select_sm(
            SharedString::from(format!("color-{part}")),
            "Color",
            100.0,
            self.color_menu == Some(part),
            std::rc::Rc::new(cx.listener(move |this, open: &bool, _, cx| {
                this.color_menu = open.then_some(part);
                cx.notify();
            })),
            options,
            p,
        )
    }

    fn field_head(
        &self,
        name: String,
        optional: bool,
        tool: Option<AnyElement>,
        p: &Palette,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_h(px(28.0))
            .child(ui::text(name, 16.0, 22.0, FontWeight::MEDIUM, p.ink))
            .when(optional, |d| d.child(ui::meta("Optional", p)))
            .child(div().flex_1())
            .children(tool)
    }

    fn cards_section(&self, form: &Form, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let live: Vec<&CardRecordView> = form
            .cards
            .iter()
            .filter(|c| c.status == RecordStatus::Live)
            .collect();
        if live.is_empty() {
            return None;
        }
        let rows = live.into_iter().map(|c| {
            let (id, suspended) = (c.id.clone(), c.suspended);
            ui::setting_row(
                variant_name(&form.note_type, &c.variant),
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(ui::meta(if suspended { "Suspended" } else { "Active" }, p))
                    .child(
                        ui::switch(
                            SharedString::from(format!("card {}", c.variant)),
                            !suspended,
                            p,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.set_suspended(id.clone(), !suspended, cx)
                            },
                        )),
                    )
                    .into_any_element(),
                p,
            )
        });
        Some(
            ui::section(
                "Cards",
                Some(ui::legend("Suspended cards are not studied", p).into_any_element()),
                p,
            )
            .child(ui::settings(rows, p)),
        )
    }

    fn remove_section(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let delete = ui::button(
            "delete",
            if self.armed {
                "Delete this note?"
            } else {
                "Delete note"
            },
            if self.armed {
                Btn::DangerConfirm
            } else {
                Btn::Danger
            },
            Size::Md,
            p,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.delete(cx)));
        ui::section("Archive or delete", None, p)
            .child(ui::small(
                "Archive keeps the note and the history of its cards, out of study, until you restore it. Delete keeps only the history of the cards you answered. A later import of the deck does not add a deleted note back without asking.",
                p,
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        ui::button("archive", "Archive note", Btn::Default, Size::Md, p).on_click(
                            cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.set_archived(true, window, cx)
                            }),
                        ),
                    )
                    .child(delete),
            )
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
        let Some(form) = &self.form else {
            col = col.child(head);
            if let Some(e) = &self.error {
                col = col.child(ui::error_notice(e.clone(), p));
            }
            let browse = ui::button("browse", "Browse", Btn::Default, Size::Md, p).on_click(
                |_, window, cx| window.dispatch_action(Box::new(Navigate(Route::Browse(None))), cx),
            );
            return ui::page("edit", col.child(div().flex().child(browse)))
                .key_context("Edit")
                .track_focus(&self.focus);
        };
        let archived = form.archived();
        head = head.child(ui::badge(type_name(&form.note_type), Badge::Neutral, p));
        col = col.child(head).child(
            div()
                .flex()
                .gap(px(6.0))
                .child(ui::meta(format!("{} ·", form.view.deck_id), p))
                .child(ui::mono(form.view.note_id.clone(), p.ink3)),
        );
        if archived {
            col = col.child(
                ui::notice(None, p)
                    .items_center()
                    .child(ui::badge("archived", Badge::Suspended, p))
                    .child(
                        ui::small(
                            "This note is in the archive. Its cards keep their history and are not studied. Restore it to study and edit it again.",
                            p,
                        )
                        .text_color(p.ink)
                        .flex_1()
                        .min_w(px(0.0)),
                    )
                    .child(
                        ui::button("restore", "Restore note", Btn::Default, Size::Sm, p).on_click(
                            cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.set_archived(false, window, cx)
                            }),
                        ),
                    ),
            );
        }
        if let Some(e) = &self.error {
            col = col.child(ui::error_notice(e.clone(), p));
        }
        if self.warned {
            col = col.child(ui::notice(Some(p.hard), p).child(ui::small(
                format!(
                    "You have unsaved changes. Leave again to discard them, or press {} to save.",
                    crate::app::mod_key("↵")
                ),
                p,
            )));
        }
        let field = |head: Div, hint: Option<&'static str>, control: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(head)
                .children(hint.map(|h| ui::small(h, p).text_color(p.ink3)))
                .child(control)
        };
        let mut fields_col = div().flex().flex_col().gap(px(20.0));
        for (i, f) in form.parts.iter().enumerate() {
            let mut name = f.spec.label.to_string();
            match (&f.label, f.count > 1) {
                (Some(l), _) => name.push_str(&format!(" · {l}")),
                (None, true) => name.push_str(&format!(" · part {}", f.index + 1)),
                (None, false) => {}
            }
            let cloze = !archived && form.note_type == "cloze" && f.spec.field == "text";
            let tool = (!archived).then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(cloze, |d| {
                        d.child(
                            ui::button(
                                SharedString::from(format!("make-cloze-{i}")),
                                "Make cloze",
                                Btn::Default,
                                Size::Sm,
                                p,
                            )
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, window, cx| {
                                    this.make_cloze(i, window, cx)
                                },
                            )),
                        )
                    })
                    .child(self.color_tool(i, p, cx))
                    .into_any_element()
            });
            let head = self.field_head(name, !archived && !f.spec.required, tool, p);
            let mut control = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .font_family(FONT_MONO)
                .text_size(px(15.0))
                .child(Textarea::new(&f.input).readonly(archived));
            if f.media > 0 {
                control = control.child(ui::meta(
                    format!(
                        "{} kept with this part",
                        format::plural(f.media, "media file")
                    ),
                    p,
                ));
            }
            let hint = f.spec.hint.filter(|_| f.index == 0);
            fields_col = fields_col.child(field(head, hint, control.into_any_element()));
        }
        let text_of = |i: &Entity<InputState>| !i.read(cx).value().trim().is_empty();
        if let Some(t) = form.typed.as_ref().filter(|t| !archived || text_of(t)) {
            fields_col = fields_col.child(field(
                self.field_head("Typed answer".into(), !archived, None, p),
                Some("You type this before the reveal on the forward card"),
                div()
                    .w_full()
                    .child(Input::new(t).readonly(archived))
                    .into_any_element(),
            ));
        }
        if !archived || text_of(&form.tags) {
            fields_col = fields_col.child(field(
                self.field_head("Tags".into(), !archived, None, p),
                Some("Separated by spaces. Use / for levels, such as jlpt/n5"),
                div()
                    .w_full()
                    .child(Input::new(&form.tags).readonly(archived))
                    .into_any_element(),
            ));
        }
        if !archived {
            fields_col = fields_col.child(ui::small(
                "Fields take plain text or simple HTML: <b>, <mark>, <ruby>, lists, tables and MathML. Inza rejects anything else and says how to fix it.",
                p,
            ));
        }
        let mut row = div().flex().items_center().gap(px(8.0));
        if !archived {
            let save = if self.dirty {
                ui::button("save", "Save", Btn::Solid, Size::Md, p)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Save), cx))
            } else {
                ui::button_disabled("save", "Save", Size::Md, p)
            };
            row = row.child(ui::hint_side(save, mod_key("↵"), p));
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
        if let Some(r) = &self.result {
            row = row.child(ui::meta(r.clone(), p).text_color(p.good_ink));
        } else if self.dirty {
            row = row.child(ui::meta("Not saved", p));
        }
        col = col.child(fields_col.child(row));
        if !archived {
            col = col
                .children(self.cards_section(form, p, cx))
                .child(self.remove_section(p, cx));
        }
        ui::page("edit", col)
            .key_context("Edit")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::save))
    }
}

#[cfg(test)]
mod tests {
    use super::next_cloze_id;

    #[test]
    fn a_new_cloze_takes_the_next_unused_id() {
        assert_eq!(next_cloze_id(["no cloze"]), "c1");
        assert_eq!(
            next_cloze_id([
                r#"<span data-cloze="c1">a</span> <span data-cloze='c3'>b</span>"#,
                r#"<span data-cloze = "c10">c</span>"#,
            ]),
            "c11"
        );
    }
}
