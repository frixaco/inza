//! Sync issues (SYNC_DESIGN §6.2): both versions side by side; the learner
//! chooses one per field or writes a new value. Rejected changes are
//! listed below.

use std::collections::{BTreeMap, HashMap};

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::*;
use inza_core::{ConflictEntry, FieldChoice, RejectedEntry};
use serde_json::Value;

use crate::format;
use crate::state::{AppState, StateEvent};
use crate::theme::AppTheme;
use crate::ui::{self, Badge, Btn, Size};

pub struct ConflictsView {
    state: Entity<AppState>,
    focus: FocusHandle,
    open: Vec<ConflictEntry>,
    rejected: Vec<RejectedEntry>,
    picks: HashMap<String, HashMap<u32, Pick>>,
    /// The new value of each writable field, by conflict and field.
    inputs: HashMap<(String, u32), Entity<TextareaState>>,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

#[derive(Clone, Copy, PartialEq)]
enum Pick {
    /// The version the server kept.
    Current,
    Proposed,
    /// The learner's new value.
    Value,
}

/// `answer` → `Answer`, `masks/acl` → `Mask acl` (as on web).
fn field_name(name: &str) -> String {
    match name.strip_prefix("masks/") {
        Some(m) => format!("Mask {m}"),
        None => {
            let mut c = name.chars();
            c.next()
                .map(|f| {
                    f.to_uppercase()
                        .chain(c)
                        .collect::<String>()
                        .replace('_', " ")
                })
                .unwrap_or_default()
        }
    }
}

/// The HTML of a value with at most one part that holds only HTML, so it
/// can be written as text. `None` for media, labels or several parts: the
/// note editor changes those after the conflict is resolved.
fn editable_html(v: &Value) -> Option<String> {
    match v {
        Value::Null => Some(String::new()),
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => match a.as_slice() {
            [] => Some(String::new()),
            [Value::Object(o)] if o.len() == 1 => {
                o.get("html").and_then(Value::as_str).map(str::to_string)
            }
            _ => None,
        },
        _ => None,
    }
}

fn kind_text(kind: &str) -> &'static str {
    match kind {
        "field" => "Edited on two devices",
        "whole_record" => "Whole note changed on two devices",
        "edit_on_deleted" => "Deleted on one device, edited on another",
        "stale_delete" => "Deleted after an edit on another device",
        _ => "Conflict",
    }
}

impl ConflictsView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&state, |this, _, ev: &StateEvent, cx| {
            if matches!(ev, StateEvent::Synced) {
                this.reload(cx);
            }
        });
        let mut view = ConflictsView {
            state,
            focus: cx.focus_handle(),
            open: Vec::new(),
            rejected: Vec::new(),
            picks: HashMap::new(),
            inputs: HashMap::new(),
            error: None,
            _subs: vec![sub],
        };
        view.reload(cx);
        view
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let (open, rejected) = {
            let s = self.state.read(cx).store();
            (s.conflicts(true), s.rejected())
        };
        match (open, rejected) {
            (Ok(open), Ok(rej)) => {
                // A restore brings the edit back, so on a deleted record the
                // edit is the default (SYNC §6.3).
                for c in &open {
                    if is_deleted(c) {
                        self.picks.entry(c.id.clone()).or_insert_with(|| {
                            c.fields
                                .iter()
                                .map(|f| (f.field_id, Pick::Proposed))
                                .collect()
                        });
                    }
                }
                self.open = open;
                self.rejected = rej;
                self.error = None;
            }
            (Err(e), _) => {
                self.error = Some(self.state.read(cx).problem("read the sync issues", &e))
            }
            (_, Err(e)) => {
                self.error = Some(self.state.read(cx).problem("read the sync issues", &e))
            }
        }
        cx.notify();
    }

    fn resolve(&mut self, id: String, restore: bool, cx: &mut Context<Self>) {
        let Some(c) = self.open.iter().find(|c| c.id == id) else {
            return;
        };
        let picks = self.picks.get(&id);
        let choices: BTreeMap<u32, FieldChoice> = c
            .fields
            .iter()
            .map(|f| {
                let choice = match picks.and_then(|m| m.get(&f.field_id)) {
                    Some(Pick::Proposed) => FieldChoice::Proposed,
                    Some(Pick::Value) => {
                        let text = self
                            .inputs
                            .get(&(id.clone(), f.field_id))
                            .map(|i| i.read(cx).value().trim().to_string())
                            .unwrap_or_default();
                        FieldChoice::Value {
                            value: if text.is_empty() {
                                Value::Null
                            } else {
                                serde_json::json!([{ "html": text }])
                            },
                        }
                    }
                    _ => FieldChoice::Current,
                };
                (f.field_id, choice)
            })
            .collect();
        let r = self
            .state
            .read(cx)
            .store()
            .resolve_conflict(&id, &choices, restore);
        match r {
            Ok(()) => {
                self.picks.remove(&id);
                self.inputs.retain(|(c, _), _| *c != id);
                self.reload(cx);
                self.state.update(cx, |s, cx| s.changed(cx));
            }
            Err(e) => self.error = Some(self.state.read(cx).problem("resolve the conflict", &e)),
        }
        cx.notify();
    }

    fn pick(&mut self, id: &str, field: u32, pick: Pick, cx: &mut Context<Self>) {
        self.picks
            .entry(id.to_string())
            .or_default()
            .insert(field, pick);
        cx.notify();
    }

    /// The new value box of a writable field: it starts with the kept
    /// value, and typing in it chooses it.
    fn input(
        &mut self,
        id: &str,
        field: u32,
        own: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let key = (id.to_string(), field);
        if let Some(i) = self.inputs.get(&key) {
            return i.clone();
        }
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .default_value(own)
        });
        let id = id.to_string();
        self._subs
            .push(cx.subscribe(&input, move |this, _, ev, cx| {
                if matches!(ev, InputEvent::Change | InputEvent::Focus) {
                    this.pick(&id, field, Pick::Value, cx);
                }
            }));
        self.inputs.insert(key, input.clone());
        input
    }
}

fn is_deleted(c: &ConflictEntry) -> bool {
    c.kind == "edit_on_deleted" || c.kind == "stale_delete"
}

impl Focusable for ConflictsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ConflictsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let p = &p;
        let mut col = div().child(ui::page_head("Sync issues", p)).child(ui::small(
            "When two devices change the same field differently, the first one to sync wins on the server and Inza keeps both versions here. Nothing is overwritten until you choose. Open conflicts do not block study or sync.",
            p,
        ));
        if let Some(e) = &self.error {
            col = col.child(ui::error_notice(e.clone(), p));
        }
        if self.open.is_empty() && self.rejected.is_empty() {
            col = col.child(ui::body("No sync issues.", p));
        }
        let open = self.open.clone();
        for (ci, c) in open.iter().enumerate() {
            let deleted = is_deleted(c);
            let all = c.fields.iter().all(|f| {
                self.picks
                    .get(&c.id)
                    .is_some_and(|m| m.contains_key(&f.field_id))
            });
            let mut list = ui::list(p);
            for (fi, f) in c.fields.iter().enumerate() {
                let pick = self
                    .picks
                    .get(&c.id)
                    .and_then(|m| m.get(&f.field_id))
                    .copied();
                let set = |to: Pick| {
                    let id = c.id.clone();
                    let field = f.field_id;
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.pick(&id, field, to, cx))
                };
                let mut versions = div()
                    .flex()
                    .gap(px(8.0))
                    .child(ui::version(
                        SharedString::from(format!("cur-{ci}-{fi}")),
                        "Kept · synced first",
                        format::content_text(&f.current),
                        pick == Some(Pick::Current),
                        Box::new(set(Pick::Current)),
                        p,
                    ))
                    .child(ui::version(
                        SharedString::from(format!("prop-{ci}-{fi}")),
                        "Not kept · synced later",
                        format::content_text(&f.proposed),
                        pick == Some(Pick::Proposed),
                        Box::new(set(Pick::Proposed)),
                        p,
                    ));
                // The learner may also write a new value (SYNC §6.2).
                let own = (c.record_type == "note")
                    .then(|| editable_html(&f.current))
                    .flatten()
                    .filter(|_| editable_html(&f.proposed).is_some());
                if let Some(own) = own {
                    let input = self.input(&c.id, f.field_id, own, window, cx);
                    let focus = input.read(cx).focus_handle(cx);
                    let id = c.id.clone();
                    let field = f.field_id;
                    versions = versions.child(
                        ui::version_box(
                            SharedString::from(format!("new-{ci}-{fi}")),
                            "New value",
                            pick == Some(Pick::Value),
                            p,
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            window.focus(&focus, cx);
                            this.pick(&id, field, Pick::Value, cx)
                        }))
                        .child(
                            // `.version__input`: the text lines up with the
                            // other versions; the smallest editor keeps a
                            // 4 px side inset.
                            div().ml(px(-4.0)).child(
                                Textarea::new(&input)
                                    .appearance(false)
                                    .xsmall()
                                    .text_size(px(15.0))
                                    .line_height(px(22.0)),
                            ),
                        ),
                    );
                }
                list = list.child(
                    ui::list_item(fi == 0, p)
                        .flex_col()
                        .items_stretch()
                        .child(ui::text(
                            field_name(&f.name),
                            16.0,
                            22.0,
                            FontWeight::MEDIUM,
                            p.ink,
                        ))
                        .child(versions),
                );
            }
            let id = c.id.clone();
            let actions = if deleted {
                let id2 = id.clone();
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        ui::button(
                            SharedString::from(format!("keep-del-{ci}")),
                            "Keep deleted",
                            Btn::Default,
                            Size::Md,
                            p,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.resolve(id.clone(), false, cx)),
                        ),
                    )
                    .child(
                        ui::button(
                            SharedString::from(format!("restore-{ci}")),
                            "Restore with the edit",
                            Btn::Default,
                            Size::Md,
                            p,
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.resolve(id2.clone(), true, cx)),
                        ),
                    )
            } else if all {
                div().flex().child(
                    ui::button(
                        SharedString::from(format!("resolve-{ci}")),
                        "Keep chosen versions",
                        Btn::Default,
                        Size::Md,
                        p,
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.resolve(id.clone(), false, cx)),
                    ),
                )
            } else {
                div()
                    .flex()
                    .gap(px(8.0))
                    .items_center()
                    .child(ui::button_disabled(
                        SharedString::from(format!("resolve-{ci}")),
                        "Keep chosen versions",
                        Size::Md,
                        p,
                    ))
                    .child(ui::meta("Choose a version of each field.", p))
            };
            col = col.child(
                ui::section(
                    kind_text(&c.kind),
                    Some(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(ui::badge(c.record_type.clone(), Badge::Neutral, p))
                            .child(ui::mono(c.record_id.clone(), p.ink3))
                            .into_any_element(),
                    ),
                    p,
                )
                .child(list)
                .child(actions),
            );
        }
        if !self.rejected.is_empty() {
            let mut list = ui::list(p);
            for (i, r) in self.rejected.iter().enumerate() {
                let head = div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        ui::text(r.reason.clone(), 15.0, 20.0, FontWeight::MEDIUM, p.ink).flex_1(),
                    )
                    .child(ui::mono(format!("#{}", r.seq), p.ink3));
                let mut item = ui::list_item(i == 0, p)
                    .flex_col()
                    .items_stretch()
                    .debug_selector(move || format!("rejected {i}"))
                    .child(head);
                // The value only this device has (§9.5): shown so the
                // learner can write it again.
                if let Some(lost) = &r.lost {
                    let mut col = div()
                        .debug_selector(move || format!("lost {i}"))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .items_center()
                                .child(ui::badge(lost.record_type.clone(), Badge::Neutral, p))
                                .child(ui::mono(lost.record_id.clone(), p.ink3)),
                        );
                    for (name, text) in lost_fields(lost) {
                        col = col.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(ui::legend(format!("Your {name}, not kept"), p))
                                .child(ui::text(text, 15.0, 22.0, FontWeight::NORMAL, p.ink2)),
                        );
                    }
                    item = item.child(col);
                }
                list = list.child(item);
            }
            col = col.child(
                ui::section(
                    "Rejected changes",
                    Some(ui::legend("the server kept its value", p).into_any_element()),
                    p,
                )
                .child(list),
            );
        }
        ui::page("conflicts", col).track_focus(&self.focus)
    }
}

/// The lost field values of a rejected change, as text: `(name, text)`.
fn lost_fields(lost: &inza_core::LostChange) -> Vec<(String, String)> {
    lost.fields
        .iter()
        .map(|f| {
            let t = format::content_text(&f.value).trim().to_string();
            (f.name.clone(), if t.is_empty() { "—".into() } else { t })
        })
        .collect()
}

impl ConflictsView {
    /// The lost values of the `i`th rejected change, for tests.
    #[cfg(test)]
    pub fn lost_text(&self, i: usize) -> Vec<(String, String)> {
        self.rejected[i]
            .lost
            .as_ref()
            .map(lost_fields)
            .unwrap_or_default()
    }
}

/// An open conflict: another device makes its change and syncs first
/// through an in-memory server, then this store makes its change and syncs.
#[cfg(any(test, feature = "screenshot"))]
pub fn make_conflict(
    store: &mut inza_core::Store,
    theirs: impl FnOnce(&mut inza_core::Store),
    mine: impl FnOnce(&mut inza_core::Store),
) {
    use std::sync::Arc;
    use std::sync::atomic::AtomicI64;

    use inza_core::sync::server::{MemServerStore, Server, ServerConfig};
    use inza_core::sync::sim::{DirectTransport, TestEnv};
    use inza_core::sync::types::{AccountId, Epoch};
    use inza_core::{Store, core_hooks, schema};

    let now = format::now_ms();
    let mut server = Server::new(
        MemServerStore::new(schema::CARD, Epoch([1; 16])),
        core_hooks(),
        ServerConfig::default(),
    );
    let mut sync = |s: &mut Store| {
        let report = s
            .sync(&mut DirectTransport {
                server: &mut server,
                account: AccountId("acct".into()),
                now,
            })
            .unwrap();
        assert!(report.done, "{report:?}");
    };
    let mut other = Store::open_in_memory(TestEnv::new(Arc::new(AtomicI64::new(now)), 2)).unwrap();
    sync(store);
    sync(&mut other);
    theirs(&mut other);
    sync(&mut other);
    mine(store);
    sync(store);
}

/// Sets the answer of a prompt-and-answer note.
#[cfg(any(test, feature = "screenshot"))]
pub fn set_answer(store: &mut inza_core::Store, key: &str, html: &str) {
    use inza_core::deck::{NoteBody, Part};
    let mut n = store.note(key).unwrap().note;
    if let NoteBody::PromptResponse(p) = &mut n.body {
        p.answer = vec![Part::html(html)];
    }
    store
        .edit_note(key, n, &Default::default(), &Default::default())
        .unwrap();
}
