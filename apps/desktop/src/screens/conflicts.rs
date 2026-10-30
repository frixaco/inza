//! Conflicts (SYNC_DESIGN §6.2): both versions side by side; the learner
//! chooses per field. Rejected changes are listed below.

use std::collections::{BTreeMap, HashMap};

use gpui_kit::*;
use inza_core::{ConflictEntry, FieldChoice};

use crate::format;
use crate::state::{AppState, StateEvent};
use crate::theme::AppTheme;
use crate::ui::{self, Badge, Btn, Size};

pub struct ConflictsView {
    state: Entity<AppState>,
    focus: FocusHandle,
    open: Vec<ConflictEntry>,
    /// `(reason, server seq)`.
    rejected: Vec<(String, u64)>,
    /// Per conflict, per field: true = the other device's version.
    picks: HashMap<String, HashMap<u32, bool>>,
    error: Option<String>,
    _sub: Subscription,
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
            error: None,
            _sub: sub,
        };
        view.reload(cx);
        view
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let (open, rejected) = {
            let s = self.state.read(cx).store();
            (s.conflicts(true), s.device().rejections())
        };
        match (open, rejected) {
            (Ok(open), Ok(rej)) => {
                self.open = open;
                self.rejected = rej.into_iter().map(|r| (r.reason, r.seq)).collect();
                self.error = None;
            }
            (Err(e), _) => self.error = Some(format!("Inza could not read the conflicts: {e}")),
            (_, Err(e)) => self.error = Some(format!("Inza could not read the conflicts: {e}")),
        }
        cx.notify();
    }

    fn resolve(&mut self, id: String, restore: bool, cx: &mut Context<Self>) {
        let picks = self.picks.get(&id).cloned().unwrap_or_default();
        let choices: BTreeMap<u32, FieldChoice> = picks
            .into_iter()
            .map(|(f, other)| {
                (
                    f,
                    if other {
                        FieldChoice::Proposed
                    } else {
                        FieldChoice::Current
                    },
                )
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
                self.reload(cx);
                self.state.update(cx, |s, cx| s.changed(cx));
            }
            Err(e) => self.error = Some(format!("Inza could not resolve the conflict: {e}")),
        }
        cx.notify();
    }
}

impl Focusable for ConflictsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ConflictsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let p = &p;
        let mut col = div().child(ui::page_head("Conflicts", p)).child(ui::small(
            "When two devices change the same field differently, the first one to sync wins on the server and Inza keeps both versions here. Nothing is overwritten until you choose. Open conflicts do not block study or sync.",
            p,
        ));
        if let Some(e) = &self.error {
            col = col.child(ui::error_notice(e.clone(), p));
        }
        if self.open.is_empty() && self.rejected.is_empty() {
            col = col.child(ui::body("No open conflicts.", p));
        }
        for (ci, c) in self.open.iter().enumerate() {
            let picks = self.picks.get(&c.id);
            let deleted = c.kind == "edit_on_deleted" || c.kind == "stale_delete";
            let all = c
                .fields
                .iter()
                .all(|f| picks.is_some_and(|m| m.contains_key(&f.field_id)));
            let mut list = ui::list(p);
            for (fi, f) in c.fields.iter().enumerate() {
                let pick = picks.and_then(|m| m.get(&f.field_id)).copied();
                let set = |other: bool| {
                    let id = c.id.clone();
                    let field = f.field_id;
                    Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.picks
                            .entry(id.clone())
                            .or_default()
                            .insert(field, other);
                        cx.notify();
                    })) as ui::OnClick
                };
                list = list.child(
                    ui::list_item(fi == 0, p)
                        .flex_col()
                        .items_stretch()
                        .child(
                            div()
                                .flex()
                                .child(ui::badge(f.name.clone(), Badge::Neutral, p)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .child(ui::version(
                                    SharedString::from(format!("cur-{ci}-{fi}")),
                                    "Kept on the server",
                                    format::content_text(&f.current),
                                    pick == Some(false),
                                    set(false),
                                    p,
                                ))
                                .child(ui::version(
                                    SharedString::from(format!("prop-{ci}-{fi}")),
                                    "Synced later",
                                    format::content_text(&f.proposed),
                                    pick == Some(true),
                                    set(true),
                                    p,
                                )),
                        ),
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
                div().flex().child(ui::button_disabled(
                    SharedString::from(format!("resolve-{ci}")),
                    "Keep chosen versions",
                    Size::Md,
                    p,
                ))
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
            for (i, (reason, seq)) in self.rejected.iter().enumerate() {
                list = list.child(
                    ui::list_item(i == 0, p)
                        .child(
                            ui::text(reason.clone(), 15.0, 20.0, FontWeight::MEDIUM, p.ink)
                                .flex_1(),
                        )
                        .child(ui::mono(format!("#{seq}"), p.ink3)),
                );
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
        div()
            .track_focus(&self.focus)
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(ui::page("conflicts", false, col))
    }
}
