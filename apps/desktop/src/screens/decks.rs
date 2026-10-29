//! Decks: every deck with today's counts (DeckRow), Study all, Import.

use gpui_kit::*;

use crate::app::{DeckRow, InzaApp, Screen, page, page_head};
use crate::theme::Palette;
use crate::ui::{self, Btn, Size};

impl InzaApp {
    pub fn render_decks(&self, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let due = self.all.new + self.all.learning + self.all.review;
        let mut head = page_head("Decks", p).child(ui::hint_side(
            ui::button("import", "Import", Btn::Ghost, Size::Md, p)
                .on_click(cx.listener(|this, _, window, cx| this.go(Screen::Import, window, cx))),
            "I",
            p,
        ));
        if due > 0 {
            head = head.child(ui::hint_side(
                ui::button("study-all", "Study all", Btn::Solid, Size::Md, p)
                    .on_click(cx.listener(|this, _, window, cx| this.start_study(None, window, cx))),
                "↵",
                p,
            ));
        }
        let mut col = div().child(head);
        if let Some(e) = &self.error {
            col = col.child(ui::notice(Some(p.again), p).child(ui::error_text(e.clone(), p)));
        }
        if self.decks.is_empty() {
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(16.0))
                    .py(px(32.0))
                    .child(ui::body("No decks yet. Import a deck package (a folder or a ZIP).", p))
                    .child(
                        ui::button("import-first", "Import a deck", Btn::Solid, Size::Md, p).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.go(Screen::Import, window, cx);
                                this.pick_package(window, cx);
                            }),
                        ),
                    ),
            );
        } else {
            let mut list = div().flex().flex_col().gap(px(8.0)).child(
                div()
                    .flex()
                    .justify_end()
                    .px(px(16.0))
                    .child(ui::counts_head(44.0, p)),
            );
            for (i, row) in self.decks.iter().enumerate() {
                list = list.child(deck_row(i, row, p, cx));
            }
            col = col.child(list);
        }
        page("decks", false, col)
    }
}

fn deck_row(i: usize, r: &DeckRow, p: &Palette, cx: &mut Context<InzaApp>) -> impl IntoElement {
    let left = r.counts.new + r.counts.learning + r.counts.review;
    let all = r.done + left;
    let id = r.deck.id.clone();
    let hover = p.hover;
    div()
        .id(("deck", i))
        .flex()
        .flex_col()
        .border_1()
        .border_color(p.line)
        .rounded(px(10.0))
        .bg(p.surface)
        .overflow_hidden()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(cx.listener(move |this, _, window, cx| this.start_study(Some(id.clone()), window, cx)))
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
                        .child(ui::text(r.deck.title.clone(), 17.0, 22.0, FontWeight::SEMIBOLD, p.ink))
                        .child(
                            div()
                                .flex()
                                .gap(px(12.0))
                                .child(ui::text(
                                    format!("{} / {}", ui::fmt_int(r.done), ui::fmt_int(all)),
                                    13.0,
                                    18.0,
                                    FontWeight::SEMIBOLD,
                                    p.ink2,
                                ))
                                .child(ui::meta(format!("{} cards", ui::fmt_int(r.cards)), p)),
                        ),
                )
                .child(ui::counts_row(r.counts, 44.0, p)),
        )
        .child(ui::meter(
            if all > 0 { r.done as f32 / all as f32 } else { 0.0 },
            3.0,
            false,
            p.ink2,
            p,
        ))
}
