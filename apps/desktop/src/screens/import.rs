//! Import a deck package (DECK_DESIGN §11): choose a ZIP or a folder (native
//! dialog or drop), prepare it off the main thread, preview what changes
//! with the learner's choices (target deck, conflicts side by side, missing
//! notes Keep or Remove, deleted notes, renames), then apply in one
//! transaction.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::*;
use inza_core::import::{DeckTarget, MissingChoice, Pick, TargetMode};
use inza_core::{ImportChoices, ImportPreview, PreparedImport};

use crate::app::{Navigate, Route, mod_key};
use crate::format;
use crate::lock;
use crate::state::AppState;
use crate::theme::{AppTheme, Palette};
use crate::ui::{self, Badge, Btn, OnClick, Size};

actions!(
    import,
    [
        /// Write the previewed import.
        Apply
    ]
);

#[derive(Default)]
enum Stage {
    #[default]
    Pick,
    Reading(String),
    Preview,
    Applying,
    Done {
        deck_id: String,
        title: String,
        added: usize,
        updated: usize,
    },
}

pub struct ImportView {
    state: Entity<AppState>,
    focus: FocusHandle,
    stage: Stage,
    prepared: Option<Arc<PreparedImport>>,
    preview: Option<ImportPreview>,
    choices: ImportChoices,
    error: Option<inza_core::Error>,
    /// "Show all" pressed for the added list.
    show_all_added: bool,
    /// The read or the write in progress; dropping it drops its result.
    task: Option<Task<()>>,
    /// The preview of the latest choices, computed off the main thread
    /// (a large deck takes half a second); a newer choice drops it.
    previewing: Option<Task<()>>,
}

impl ImportView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        ImportView {
            state,
            focus: cx.focus_handle(),
            stage: Stage::Pick,
            prepared: None,
            preview: None,
            choices: ImportChoices::default(),
            error: None,
            show_all_added: false,
            task: None,
            previewing: None,
        }
    }

    /// The target mode of the preview on show, for tests.
    #[cfg(test)]
    pub fn preview_mode(&self) -> Option<TargetMode> {
        self.preview.as_ref().map(|p| p.target.mode.clone())
    }

    /// The stage, for tests.
    #[cfg(test)]
    pub fn stage_name(&self) -> &'static str {
        match self.stage {
            Stage::Pick => "pick",
            Stage::Reading(_) => "reading",
            Stage::Preview => "preview",
            Stage::Applying => "applying",
            Stage::Done { .. } => "done",
        }
    }

    /// Back to the start. The focus handle stays, so the screen keeps the
    /// focus and its keys (⌘↵).
    fn reset(&mut self, cx: &mut Context<Self>) {
        let focus = self.focus.clone();
        *self = ImportView::new(self.state.clone(), cx);
        self.focus = focus;
        cx.notify();
    }

    /// Opens the native dialog for a ZIP file or a package folder.
    pub fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.prepare(path, window, cx))
                .ok();
        })
        .detach();
    }

    /// Reads and validates a package off the main thread, then previews it
    /// with the default choices. A package already in preview is dropped.
    pub fn prepare(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().to_string(),
        );
        self.reset(cx);
        self.stage = Stage::Reading(name);
        let read = cx
            .background_executor()
            .spawn(async move { inza_core::import::prepare_path(&path) });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let r = read.await;
            this.update(cx, |this, cx| {
                match r {
                    Ok(prepared) => {
                        this.prepared = Some(Arc::new(prepared));
                        this.stage = Stage::Preview;
                        this.update_preview(cx);
                    }
                    Err(e) => {
                        this.stage = Stage::Pick;
                        this.error = Some(e);
                    }
                }
                this.task = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Recomputes the preview for the current choices, off the main
    /// thread.
    fn update_preview(&mut self, cx: &mut Context<Self>) {
        let Some(prepared) = self.prepared.clone() else {
            return;
        };
        let (store, choices) = (self.state.read(cx).store_handle(), self.choices.clone());
        let read = cx
            .background_executor()
            .spawn(async move { lock(&store).preview_import(&prepared, &choices) });
        self.previewing = Some(cx.spawn(async move |this, cx| {
            let r = read.await;
            this.update(cx, |this, cx| {
                this.previewing = None;
                match r {
                    Ok(p) => {
                        this.preview = Some(p);
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(crate) fn set_choices(
        &mut self,
        f: impl FnOnce(&mut ImportChoices),
        cx: &mut Context<Self>,
    ) {
        f(&mut self.choices);
        self.update_preview(cx);
    }

    fn apply(&mut self, _: &Apply, window: &mut Window, cx: &mut Context<Self>) {
        // Not before the learner has seen a preview.
        if !matches!(self.stage, Stage::Preview) || self.preview.is_none() {
            return;
        }
        let Some(prepared) = self.prepared.clone() else {
            return;
        };
        let choices = self.choices.clone();
        let store = self.state.read(cx).store_handle();
        self.previewing = None;
        self.stage = Stage::Applying;
        cx.notify();
        let write = cx
            .background_executor()
            .spawn(async move { lock(&store).apply_import(&prepared, &choices) });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let r = write.await;
            this.update(cx, |this, cx| {
                match r {
                    Ok(rep) => {
                        this.stage = Stage::Done {
                            deck_id: rep.deck_id,
                            title: rep.preview.title.clone(),
                            added: rep.preview.added.len(),
                            updated: rep.preview.updated.len(),
                        };
                        this.prepared = None;
                        this.preview = None;
                        this.state.update(cx, |s, cx| s.changed(cx));
                    }
                    Err(e) => {
                        this.stage = Stage::Preview;
                        this.error = Some(e);
                    }
                }
                this.task = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// A click handler that runs `f` on this view.
    fn on(
        &self,
        cx: &mut Context<Self>,
        f: impl Fn(&mut ImportView, &mut Context<ImportView>) + 'static,
    ) -> OnClick {
        Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| f(this, cx)))
    }

    fn preview_view(
        &self,
        mut col: Div,
        pv: &ImportPreview,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let busy = matches!(self.stage, Stage::Applying);
        let conflicts: Vec<_> = pv
            .updated
            .iter()
            .chain(&pv.learner_created)
            .filter(|u| !u.conflicts.is_empty())
            .collect();
        let n_conflicts: usize =
            conflicts.iter().map(|u| u.conflicts.len()).sum::<usize>() + pv.deck_conflicts.len();
        let changed: Vec<_> = pv
            .updated
            .iter()
            .filter(|u| {
                !u.package_fields.is_empty()
                    || !u.tags_added.is_empty()
                    || !u.tags_removed.is_empty()
                    || u.type_change.is_some()
                    || u.restored
                    || u.personal_filled
                    || u.merge_invalid
            })
            .collect();
        let mode = pv.target.mode.clone();
        let target_line = match mode {
            TargetMode::New => "A new deck.".to_string(),
            TargetMode::Update => format!(
                "Updates your deck {}.",
                pv.target
                    .candidates
                    .iter()
                    .find(|d| d.id == pv.target.deck_id)
                    .map_or(pv.target.deck_id.clone(), |d| d.title.clone())
            ),
            TargetMode::Separate => "Imported as a separate deck.".to_string(),
        };
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(ui::legend(pv.package_id.clone(), p))
                .child(ui::heading(pv.title.clone(), p))
                .child(ui::small(target_line, p)),
        );

        if !pv.target.candidates.is_empty() {
            let first = pv.target.candidates[0].id.clone();
            let update = mode == TargetMode::Update;
            col = col.child(
                ui::notice(pv.target.title_differs.then_some(p.hard), p).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(ui::small(
                            if pv.target.title_differs {
                                "A deck with this ID exists, but its title differs. The decks may be unrelated."
                            } else {
                                "You already have this deck."
                            },
                            p,
                        ).text_color(p.ink))
                        .child(ui::seg(
                            "target",
                            vec![
                                (
                                    "Update this deck".into(),
                                    update,
                                    self.on(cx, move |this, cx| {
                                        let id = first.clone();
                                        this.set_choices(|c| c.target = DeckTarget::Update { deck_id: Some(id) }, cx)
                                    }),
                                ),
                                (
                                    "Import as a separate deck".into(),
                                    !update,
                                    self.on(cx, |this, cx| {
                                        this.set_choices(|c| c.target = DeckTarget::Separate { deck_id: None }, cx)
                                    }),
                                ),
                            ],
                            p,
                        )),
                ),
            );
        }

        col = col.child(
            div()
                .flex()
                .gap(px(16.0))
                .child(ui::stat_count(
                    "Added",
                    pv.added.len() as u32,
                    p.easy_ink,
                    p,
                ))
                .child(ui::stat_count(
                    "Updated",
                    changed.len() as u32,
                    p.good_ink,
                    p,
                ))
                .child(ui::stat_count(
                    "Conflicts",
                    n_conflicts as u32,
                    p.hard_ink,
                    p,
                ))
                .child(ui::stat_count(
                    "Missing",
                    pv.missing.len() as u32,
                    p.again_ink,
                    p,
                )),
        );
        let assets_n = pv.assets.added.len() + pv.assets.replaced.len() + pv.assets.removed.len();
        let mut summary = format!(
            "{} new cards · {} kept",
            format::number(pv.cards.new.len() as u32),
            format::number(pv.cards.kept.len() as u32)
        );
        for (n, w) in [
            (pv.cards.restored.len(), "restored"),
            (pv.cards.archived.len(), "archived"),
            (pv.cards.deleted.len(), "deleted"),
            (pv.unchanged.len(), "notes unchanged"),
            (assets_n, "media files"),
        ] {
            if n > 0 {
                summary.push_str(&format!(" · {} {w}", format::number(n as u32)));
            }
        }
        col = col.child(ui::small(summary, p));
        if !pv.deck_fields.is_empty() {
            col = col.child(
                ui::small(
                    format!(
                        "Deck {} take{} the package version.",
                        pv.deck_fields.join(", "),
                        if pv.deck_fields.len() == 1 { "s" } else { "" }
                    ),
                    p,
                )
                .debug_selector(|| "deck-fields".into()),
            );
        }

        if !pv.deck_conflicts.is_empty() {
            let mut list = ui::list(p);
            for (i, c) in pv.deck_conflicts.iter().enumerate() {
                let mut pick = |which: Pick| {
                    let field = c.field.clone();
                    self.on(cx, move |this, cx| {
                        let field = field.clone();
                        this.set_choices(
                            |ch| {
                                ch.deck_conflicts.insert(field, which);
                            },
                            cx,
                        )
                    })
                };
                let field = c.field.clone();
                list = list.child(
                    ui::list_item(i == 0, p)
                        .flex_col()
                        .items_stretch()
                        .child(ui::badge(c.field.clone(), Badge::Neutral, p))
                        .child(
                            base_line(&c.base, p)
                                .debug_selector(move || format!("deck-base {field}")),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .child(ui::version(
                                    format!("deck-mine-{}", c.field).into(),
                                    "Your version",
                                    format::content_text(&c.learner),
                                    c.chosen == Pick::Learner,
                                    pick(Pick::Learner),
                                    p,
                                ))
                                .child(ui::version(
                                    format!("deck-pkg-{}", c.field).into(),
                                    "Package version",
                                    format::content_text(&c.package),
                                    c.chosen == Pick::Package,
                                    pick(Pick::Package),
                                    p,
                                )),
                        ),
                );
            }
            col = col.child(
                ui::section(
                    "Deck details",
                    Some(
                        ui::legend("You and the package changed the same detail", p)
                            .into_any_element(),
                    ),
                    p,
                )
                .child(list),
            );
        }

        if !conflicts.is_empty() {
            let meta = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(ui::legend(
                    "Your edit and the package changed the same field",
                    p,
                ))
                .child(
                    ui::button("all-mine", "All mine", Btn::Ghost, Size::Sm, p).on_click(self.on(
                        cx,
                        |this, cx| {
                            this.set_choices(
                                |c| {
                                    c.conflicts.clear();
                                    c.note_conflicts.clear();
                                    c.all_conflicts = Some(Pick::Learner);
                                },
                                cx,
                            )
                        },
                    )),
                )
                .child(
                    ui::button("all-pkg", "All package", Btn::Ghost, Size::Sm, p).on_click(
                        self.on(cx, |this, cx| {
                            this.set_choices(
                                |c| {
                                    c.conflicts.clear();
                                    c.note_conflicts.clear();
                                    c.all_conflicts = Some(Pick::Package);
                                },
                                cx,
                            )
                        }),
                    ),
                );
            let mut list = ui::list(p);
            let mut i = 0usize;
            for u in &conflicts {
                for c in &u.conflicts {
                    let mut pick = |which: Pick| {
                        let note = u.note_id.clone();
                        let field = c.field.clone();
                        self.on(cx, move |this, cx| {
                            let (note, field) = (note.clone(), field.clone());
                            this.set_choices(
                                |ch| {
                                    ch.conflicts.entry(note).or_default().insert(field, which);
                                },
                                cx,
                            )
                        })
                    };
                    list = list.child(
                        ui::list_item(i == 0, p)
                            .flex_col()
                            .items_stretch()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(ui::mono(u.note_id.clone(), p.ink))
                                    .child(ui::badge(
                                        if c.field == "*" {
                                            "whole note".to_string()
                                        } else {
                                            c.field.clone()
                                        },
                                        Badge::Neutral,
                                        p,
                                    )),
                            )
                            .child(
                                base_line(&c.base, p).debug_selector(move || format!("base {i}")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(ui::version(
                                        format!("mine-{i}").into(),
                                        "Your version",
                                        format::content_text(&c.learner),
                                        c.chosen == Pick::Learner,
                                        pick(Pick::Learner),
                                        p,
                                    ))
                                    .child(ui::version(
                                        format!("pkg-{i}").into(),
                                        "Package version",
                                        format::content_text(&c.package),
                                        c.chosen == Pick::Package,
                                        pick(Pick::Package),
                                        p,
                                    )),
                            ),
                    );
                    i += 1;
                }
            }
            col = col.child(ui::section("Conflicts", Some(meta.into_any_element()), p).child(list));
        }

        if !pv.missing.is_empty() {
            let asking = pv.missing.iter().filter(|m| !m.remembered).count();
            let meta: AnyElement = if asking > 1 {
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        ui::button("keep-all", "Keep all", Btn::Ghost, Size::Sm, p).on_click(
                            self.on(cx, |this, cx| {
                                this.set_choices(
                                    |c| {
                                        c.missing.clear();
                                        c.all_missing = Some(MissingChoice::Keep);
                                    },
                                    cx,
                                )
                            }),
                        ),
                    )
                    .child(
                        ui::button("remove-all", "Remove all", Btn::Ghost, Size::Sm, p).on_click(
                            self.on(cx, |this, cx| {
                                this.set_choices(
                                    |c| {
                                        c.missing.clear();
                                        c.all_missing = Some(MissingChoice::Remove);
                                    },
                                    cx,
                                )
                            }),
                        ),
                    )
                    .into_any_element()
            } else {
                ui::legend("Removed notes go to the archive", p).into_any_element()
            };
            let mut list = ui::list(p);
            for (i, m) in pv.missing.iter().enumerate() {
                let mut set = |choice: MissingChoice| {
                    let note = m.note_id.clone();
                    self.on(cx, move |this, cx| {
                        let note = note.clone();
                        this.set_choices(
                            |c| {
                                c.missing.insert(note, choice);
                            },
                            cx,
                        )
                    })
                };
                let mut item =
                    ui::list_item(i == 0, p).child(ui::mono(m.note_id.clone(), p.ink).flex_1());
                if m.remembered {
                    item = item.child(ui::meta("Kept earlier", p));
                }
                list = list.child(item.child(ui::seg(
                    format!("missing-{i}"),
                    vec![
                        (
                            "Keep".into(),
                            m.choice == MissingChoice::Keep,
                            set(MissingChoice::Keep),
                        ),
                        (
                            "Remove".into(),
                            m.choice == MissingChoice::Remove,
                            set(MissingChoice::Remove),
                        ),
                    ],
                    p,
                )));
            }
            col = col.child(ui::section("Missing from the package", Some(meta), p).child(list));
        }

        if !pv.deleted.is_empty() {
            let mut list = ui::list(p);
            for (i, id) in pv.deleted.iter().enumerate() {
                let on = self.choices.restore_deleted.contains(id);
                let mut set = |restore: bool| {
                    let id = id.clone();
                    self.on(cx, move |this, cx| {
                        let id = id.clone();
                        this.set_choices(
                            |c| {
                                if restore {
                                    c.restore_deleted.insert(id);
                                } else {
                                    c.restore_deleted.remove(&id);
                                }
                            },
                            cx,
                        )
                    })
                };
                list = list.child(
                    ui::list_item(i == 0, p)
                        .child(ui::mono(id.clone(), p.ink).flex_1())
                        .child(ui::seg(
                            format!("deleted-{i}"),
                            vec![
                                ("Skip".into(), !on, set(false)),
                                ("Restore".into(), on, set(true)),
                            ],
                            p,
                        )),
                );
            }
            col = col.child(
                ui::section(
                    "Notes you deleted",
                    Some(
                        ui::legend("Not added back unless you restore them", p).into_any_element(),
                    ),
                    p,
                )
                .child(list),
            );
        }

        if !pv.renames.is_empty() {
            let mut list = ui::list(p);
            for (i, r) in pv.renames.iter().enumerate() {
                let mut set = |accept: bool| {
                    let id = r.new_note.clone();
                    self.on(cx, move |this, cx| {
                        let id = id.clone();
                        this.set_choices(
                            |c| {
                                if accept {
                                    c.rejected_renames.remove(&id);
                                } else {
                                    c.rejected_renames.insert(id);
                                }
                            },
                            cx,
                        )
                    })
                };
                list = list.child(
                    ui::list_item(i == 0, p)
                        .child(ui::mono(format!("{} → {}", r.old_note, r.new_note), p.ink).flex_1())
                        .child(ui::seg(
                            format!("rename-{i}"),
                            vec![
                                ("Move history".into(), r.accepted, set(true)),
                                ("Keep separate".into(), !r.accepted, set(false)),
                            ],
                            p,
                        )),
                );
            }
            col = col.child(
                ui::section(
                    "Possible renames",
                    Some(
                        ui::legend("Same content, new ID: scheduling moves to the new note", p)
                            .into_any_element(),
                    ),
                    p,
                )
                .child(list),
            );
        }

        if !pv.added.is_empty() {
            let mut list = ui::list(p);
            let n = if self.show_all_added {
                pv.added.len()
            } else {
                8
            };
            for (i, id) in pv.added.iter().take(n).enumerate() {
                list = list.child(ui::list_item(i == 0, p).child(ui::mono(id.clone(), p.ink)));
            }
            if pv.added.len() > n {
                list = list.child(
                    div()
                        .px(px(16.0))
                        .py(px(10.0))
                        .border_t_1()
                        .border_color(p.line)
                        .child(
                            ui::button(
                                "show-all",
                                format!("Show all {}", pv.added.len()),
                                Btn::Ghost,
                                Size::Sm,
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_all_added = true;
                                cx.notify();
                            })),
                        ),
                );
            }
            col = col.child(
                ui::section(
                    "Added",
                    Some(ui::legend(format::plural(pv.added.len(), "note"), p).into_any_element()),
                    p,
                )
                .child(list),
            );
        }

        if !changed.is_empty() {
            let mut list = ui::list(p);
            for (i, u) in changed.iter().take(50).enumerate() {
                let mut what = Vec::new();
                if !u.package_fields.is_empty() {
                    what.push(u.package_fields.join(", "));
                }
                if !u.tags_added.is_empty() {
                    what.push(format!("+{}", u.tags_added.join(" +")));
                }
                if !u.tags_removed.is_empty() {
                    what.push(format!("−{}", u.tags_removed.join(" −")));
                }
                if let Some(t) = &u.type_change {
                    what.push(format!("{} → {}", t.from, t.to));
                }
                if u.restored {
                    what.push("restored".into());
                }
                if u.personal_filled {
                    what.push("personal filled".into());
                }
                if u.merge_invalid {
                    what.push("your version kept: the merged note broke a format rule".into());
                }
                list = list.child(
                    ui::list_item(i == 0, p)
                        .child(ui::mono(u.note_id.clone(), p.ink).flex_1())
                        .child(ui::meta(what.join(" · "), p)),
                );
            }
            col = col.child(
                ui::section(
                    "Updated",
                    Some(ui::legend(format::plural(changed.len(), "note"), p).into_any_element()),
                    p,
                )
                .child(list),
            );
        }

        if assets_n > 0 {
            let mut list = ui::list(p);
            let all = pv
                .assets
                .added
                .iter()
                .map(|a| ("added", a))
                .chain(pv.assets.replaced.iter().map(|a| ("replaced", a)))
                .chain(pv.assets.removed.iter().map(|a| ("removed", a)));
            for (i, (k, a)) in all.enumerate() {
                list = list.child(
                    ui::list_item(i == 0, p)
                        .child(ui::mono(a.path.clone(), p.ink).flex_1())
                        .child(ui::meta(format!("{k} · {}", format::bytes(a.size)), p)),
                );
            }
            col = col.child(ui::section("Media", None, p).child(list));
        }

        let apply_label = if busy {
            "Importing…"
        } else if mode == TargetMode::Update {
            "Update deck"
        } else {
            "Import deck"
        };
        let apply = if busy {
            ui::button_disabled("apply", apply_label, Size::Lg, p).into_any_element()
        } else {
            ui::hint_side(
                ui::button("apply", apply_label, Btn::Solid, Size::Lg, p)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Apply), cx)),
                mod_key("↵"),
                p,
            )
            .into_any_element()
        };
        col.child(
            div()
                .flex()
                .gap(px(8.0))
                .pt(px(12.0))
                .border_t_1()
                .border_color(p.line)
                .child(apply)
                .child(
                    ui::button("cancel", "Cancel", Btn::Ghost, Size::Lg, p)
                        .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
                ),
        )
    }
}

impl Focusable for ImportView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ImportView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let p = &p;
        let mut col = div().child(ui::page_head("Import", p));
        if let Some(e) = &self.error {
            let state = self.state.read(cx);
            col = col.child(ui::core_error_notice(
                e,
                "The package",
                "Nothing was imported.",
                || state.problem("import the package", e),
                p,
            ));
        }
        col = match &self.stage {
            Stage::Pick => col.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(16.0))
                    .px(px(24.0))
                    .py(px(48.0))
                    .border_1()
                    .border_dashed()
                    .border_color(p.line_strong)
                    .rounded(px(14.0))
                    .bg(p.surface)
                    .child(ui::heading("Choose a deck package", p))
                    .child(ui::small(
                        "A ZIP file or a folder with deck.yaml, or drop it here. Nothing is written until you confirm.",
                        p,
                    ))
                    .child(
                        ui::button("choose", "Choose ZIP or folder…", Btn::Solid, Size::Md, p)
                            .on_click(cx.listener(|this, _, window, cx| this.pick(window, cx))),
                    ),
            ),
            Stage::Reading(name) => col.child(ui::body(format!("Reading and checking {name}…"), p)),
            Stage::Preview | Stage::Applying => match &self.preview {
                Some(pv) => self.preview_view(col, pv, p, cx),
                None => col,
            },
            Stage::Done {
                deck_id,
                title,
                added,
                updated,
            } => {
                let study = Navigate(Route::Study(Some(deck_id.clone())));
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(16.0))
                        .py(px(32.0))
                        .child(ui::heading(format!("Imported {title}"), p))
                        .child(ui::body(format!("{} added, {} updated.", format::plural(*added, "note"), format::number(*updated as u32)), p))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .child(
                                    ui::button("study", "Study", Btn::Solid, Size::Md, p)
                                        .on_click(move |_, window, cx| window.dispatch_action(study.boxed_clone(), cx)),
                                )
                                .child(ui::button("decks", "Decks", Btn::Default, Size::Md, p).on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(Navigate(Route::Decks)), cx)
                                }))
                                .child(ui::button("another", "Import another", Btn::Ghost, Size::Md, p).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.reset(cx);
                                        this.pick(window, cx);
                                    }),
                                )),
                        ),
                )
            }
        };
        ui::page("import", col)
            .key_context("Import")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::apply))
    }
}

/// What the last import had for a conflicting field, so each side shows
/// what it changed (DECK §11). Empty when the base is unknown or absent.
fn base_line(base: &serde_json::Value, p: &Palette) -> Div {
    let t = format::content_text(base);
    let t = t.trim();
    if base.is_null() || t.is_empty() {
        return div();
    }
    div()
        .flex()
        .gap(px(6.0))
        .child(ui::legend("Last import", p))
        .child(ui::small(t.to_string(), p).text_color(p.ink3))
}
