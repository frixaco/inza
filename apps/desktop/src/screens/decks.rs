//! Decks: every deck with today's counts (DeckRow), Study all, Import.
//! I opens Import and ↵ studies all decks.

use gpui_kit::*;

use crate::app::{ImportDeck, Navigate, Route};
use crate::format;
use crate::state::{AppState, DeckRow};
use crate::theme::{AppTheme, Palette};
use crate::ui::{self, Btn, Size};

actions!(decks, [StudyAll, OpenImport]);

pub struct DecksView {
    state: Entity<AppState>,
    focus: FocusHandle,
    _sub: Subscription,
}

impl DecksView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        DecksView {
            _sub: cx.observe(&state, |_, _, cx| cx.notify()),
            state,
            focus: cx.focus_handle(),
        }
    }

    fn study_all(&mut self, _: &StudyAll, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).overview.due() > 0 {
            window.dispatch_action(Box::new(Navigate(Route::Study(None))), cx);
        }
    }
}

impl Focusable for DecksView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DecksView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let state = self.state.read(cx);
        let o = &state.overview;
        let mut head = ui::page_head("Decks", &p).child(ui::hint_side(
            ui::button("import", "Import", Btn::Ghost, Size::Md, &p).on_click(|_, window, cx| {
                window.dispatch_action(Box::new(Navigate(Route::Import(None))), cx)
            }),
            "I",
            &p,
        ));
        if o.due() > 0 {
            head = head.child(ui::hint_side(
                ui::button("study-all", "Study all", Btn::Solid, Size::Md, &p)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(StudyAll), cx)),
                "↵",
                &p,
            ));
        }
        let mut col = div().child(head);
        if let Some(e) = &state.error {
            col = col.child(ui::notice(Some(p.again), &p).child(ui::error_text(e.clone(), &p)));
        }
        if !o.loaded {
            // The first read of a large store takes a moment; no "No
            // decks yet" meanwhile.
            col = col.child(div().py(px(32.0)).child(ui::meta("Reading decks…", &p)));
        } else if o.decks.is_empty() {
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(16.0))
                    .py(px(32.0))
                    .child(ui::body(
                        "No decks yet. Import a deck package (a folder or a ZIP).",
                        &p,
                    ))
                    .child(
                        ui::button("import-first", "Import a deck", Btn::Solid, Size::Md, &p)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ImportDeck), cx)
                            }),
                    ),
            );
        } else {
            let mut list = div().flex().flex_col().gap(px(8.0)).child(
                div()
                    .flex()
                    .justify_end()
                    .pr(px(112.0))
                    .child(ui::counts_head(44.0, &p)),
            );
            for (i, row) in o.decks.iter().enumerate() {
                list = list.child(deck_row(i, row, &p));
            }
            col = col.child(list);
        }
        div()
            .key_context("Decks")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::study_all))
            .on_action(|_: &OpenImport, window, cx| {
                window.dispatch_action(Box::new(Navigate(Route::Import(None))), cx)
            })
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(ui::page("decks", false, col))
    }
}

/// `.deck-row`: opens a study session of the deck; Options opens its
/// settings.
fn deck_row(i: usize, r: &DeckRow, p: &Palette) -> impl IntoElement {
    let all = r.done + r.left();
    let study = Navigate(Route::Study(Some(r.deck.id.clone())));
    let options = Navigate(Route::Deck(r.deck.id.clone()));
    let hover = p.hover;
    let row = div()
        .id(("deck", i))
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .border_1()
        .border_color(p.line)
        .rounded(px(10.0))
        .bg(p.surface)
        .overflow_hidden()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(move |_, window, cx| window.dispatch_action(study.boxed_clone(), cx))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .min_h(px(64.0))
                .px(px(16.0))
                .py(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.0))
                        .child(ui::text(
                            r.deck.title.clone(),
                            17.0,
                            22.0,
                            FontWeight::SEMIBOLD,
                            p.ink,
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(12.0))
                                .child(ui::text(
                                    format!("{} / {}", format::number(r.done), format::number(all)),
                                    13.0,
                                    18.0,
                                    FontWeight::SEMIBOLD,
                                    p.ink2,
                                ))
                                .child(ui::meta(format!("{} cards", format::number(r.cards)), p)),
                        ),
                )
                .child(ui::counts_row(r.counts, 44.0, p)),
        )
        .child(ui::meter(
            if all > 0 {
                r.done as f32 / all as f32
            } else {
                0.0
            },
            3.0,
            false,
            p.ink2,
            p,
        ));
    div().flex().items_center().gap(px(8.0)).child(row).child(
        ui::button(("options", i), "Options", Btn::Ghost, Size::Sm, p)
            .w(px(88.0))
            .on_click(move |_, window, cx| window.dispatch_action(options.boxed_clone(), cx)),
    )
}
