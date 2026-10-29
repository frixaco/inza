//! Browse: search note text, filter by state (tabs with counts) and deck;
//! a row shows its card on the right, and opens the note editor.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::*;
use inza_core::render::Side;
use inza_core::sched::{Due, Phase};
use inza_core::{CardRow, SearchQuery, ShownCard, StateFilter};

use crate::app::{InzaApp, Screen, card_images, page, page_head};
use crate::card::{self, Ctx};
use crate::theme::Palette;
use crate::ui::{self, Badge, Btn, Size};

const TABS: [(Option<StateFilter>, &str); 5] = [
    (None, "All"),
    (Some(StateFilter::New), "New"),
    (Some(StateFilter::Learning), "Learning"),
    (Some(StateFilter::Review), "Review"),
    (Some(StateFilter::Suspended), "Suspended"),
];

pub struct BrowseState {
    pub input: Entity<InputState>,
    pub deck: Option<String>,
    pub state: Option<StateFilter>,
    pub rows: Vec<CardRow>,
    pub counts: Vec<usize>,
    pub selected: Option<String>,
    pub preview: Option<(ShownCard, HashMap<String, Arc<RenderImage>>)>,
    pub error: Option<String>,
}

impl BrowseState {
    pub fn new(window: &mut Window, cx: &mut Context<InzaApp>) -> Self {
        BrowseState {
            input: cx.new(|cx| InputState::new(window, cx).placeholder("Search note text")),
            deck: None,
            state: None,
            rows: Vec::new(),
            counts: vec![0; TABS.len()],
            selected: None,
            preview: None,
            error: None,
        }
    }
}

fn due_text(r: &CardRow) -> String {
    match r.due {
        Due::New { position } => format!("#{}", position + 1),
        Due::At { ms } => {
            let now = ui::now_ms();
            if ms <= now { "now".into() } else { format!("in {}", ui::fmt_secs((ms - now) as f64 / 1000.0)) }
        }
        Due::Day { day } => format!("day {day}"),
    }
}

impl InzaApp {
    pub fn reload_browse(&mut self, cx: &mut Context<Self>) {
        let text = self.browse.input.read(cx).value().trim().to_string();
        let query = |state: Option<StateFilter>, limit: u32| SearchQuery {
            deck: self.browse.deck.clone(),
            text: (!text.is_empty()).then(|| text.clone()),
            state,
            limit,
            ..SearchQuery::default()
        };
        let r = (|| -> inza_core::Result<(Vec<CardRow>, Vec<usize>)> {
            let mut s = self.store.lock().unwrap();
            let mut counts = Vec::new();
            for (st, _) in TABS {
                counts.push(s.search(&query(st, 0))?.len());
            }
            Ok((s.search(&query(self.browse.state, 500))?, counts))
        })();
        match r {
            Ok((rows, counts)) => {
                self.browse.rows = rows;
                self.browse.counts = counts;
                self.browse.error = None;
            }
            Err(e) => self.browse.error = Some(e.to_string()),
        }
        cx.notify();
    }

    fn select_card(&mut self, card_id: String, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let mut s = store.lock().unwrap();
        self.browse.preview = s
            .show_card(&card_id, Side::Back)
            .ok()
            .map(|shown| {
                let imgs = card_images(&mut self.images, &s, &shown);
                (shown, imgs)
            });
        self.browse.selected = Some(card_id);
        cx.notify();
    }

    pub fn render_browse(&self, p: &Palette, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let _ = window;
        let mut head = page_head("Browse", p);
        if let Some(d) = &self.browse.deck {
            let title = self.decks.iter().find(|r| r.deck.id == *d).map_or(d.clone(), |r| r.deck.title.clone());
            head = head.child(ui::badge(title, Badge::Neutral, p)).child(
                ui::button("all-decks", "All decks", Btn::Ghost, Size::Sm, p).on_click(cx.listener(|this, _, _, cx| {
                    this.browse.deck = None;
                    this.reload_browse(cx);
                })),
            );
        }
        let mut col = div().child(head).child(div().w_full().child(Input::new(&self.browse.input).h(px(44.0))));
        // Tabs with counts.
        let mut tabs = div().flex().border_b_1().border_color(p.line);
        for (i, (state, label)) in TABS.iter().enumerate() {
            let on = self.browse.state == *state;
            let color = match i {
                0 => p.ink2,
                1 => p.easy_ink,
                2 => p.again_ink,
                3 => p.good_ink,
                _ => p.ink3,
            };
            let state = *state;
            let ink = p.ink;
            tabs = tabs.child(
                div()
                    .id(("tab", i))
                    .h(px(44.0))
                    .px(px(7.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .border_b_2()
                    .border_color(if on { p.ink } else { transparent_black() })
                    .cursor_pointer()
                    .child(ui::text(*label, 15.0, 20.0, FontWeight::MEDIUM, if on { p.ink } else { p.ink3 }))
                    .child(ui::text(
                        ui::fmt_int(self.browse.counts.get(i).copied().unwrap_or(0) as u32),
                        13.0,
                        18.0,
                        FontWeight::MEDIUM,
                        color,
                    ))
                    .hover(move |s| s.text_color(ink))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.browse.state = state;
                        this.reload_browse(cx);
                    })),
            );
        }
        col = col.child(tabs);
        if let Some(e) = &self.browse.error {
            col = col.child(ui::error_text(e.clone(), p));
        }
        if self.browse.rows.is_empty() {
            col = col.child(ui::body("No cards match.", p));
            return page("browse", true, col);
        }
        let title_of = |id: &str| {
            self.decks.iter().find(|r| r.deck.id == id).map_or(id.to_string(), |r| r.deck.title.clone())
        };
        let th = |s: &'static str, w: Option<f32>| {
            let d = ui::legend(s, p).px(px(12.0)).py(px(8.0));
            match w {
                Some(w) => d.w(px(w)).flex_none(),
                None => d.flex_1().min_w(px(0.0)),
            }
        };
        let mut table = div().flex().flex_col().flex_1().min_w(px(0.0)).child(
            div()
                .flex()
                .border_b_1()
                .border_color(p.line)
                .child(th("Card", None))
                .child(th("Deck", Some(150.0)))
                .child(th("State", Some(110.0)))
                .child(th("Due", Some(90.0)))
                .child(th("Interval", Some(80.0)))
                .child(th("Reviews", Some(80.0))),
        );
        for (i, r) in self.browse.rows.iter().enumerate() {
            let selected = self.browse.selected.as_deref() == Some(r.card_id.as_str());
            let state = if r.suspended {
                ui::badge("suspended", Badge::Suspended, p)
            } else {
                match r.phase {
                    Phase::New => ui::badge("new", Badge::New, p),
                    Phase::Review => ui::badge("review", Badge::Review, p),
                    _ => ui::badge("learning", Badge::Learn, p),
                }
            };
            let cell = |w: f32| div().w(px(w)).flex_none().px(px(12.0)).overflow_hidden().whitespace_nowrap();
            let num = |s: String| ui::text(s, 13.0, 20.0, FontWeight::NORMAL, p.ink2).font_family(crate::theme::FONT_MONO);
            let id = r.card_id.clone();
            let key = r.note_key.clone();
            let hover = p.hover;
            let mut name = div()
                .flex_1()
                .min_w(px(0.0))
                .px(px(12.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .flex()
                .gap(px(4.0))
                .child(ui::text(
                    if r.sort_field.is_empty() { r.note_key.clone() } else { r.sort_field.clone() },
                    14.0,
                    20.0,
                    FontWeight::NORMAL,
                    if r.sort_field.is_empty() { p.ink3 } else { p.ink },
                ));
            if !r.variant.is_empty() {
                name = name.child(ui::meta(format!("· {}", r.variant), p));
            }
            let mut row = div()
                .id(("row", i))
                .flex()
                .items_center()
                .min_h(px(44.0))
                .border_b_1()
                .border_color(p.line)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(name)
                .child(cell(150.0).child(ui::text(title_of(&r.deck_id), 14.0, 20.0, FontWeight::NORMAL, p.ink2)))
                .child(cell(110.0).child(state))
                .child(cell(90.0).child(num(due_text(r))))
                .child(cell(80.0).child(num(if r.interval_days > 0 {
                    ui::fmt_secs(r.interval_days as f64 * 86400.0)
                } else {
                    "—".into()
                })))
                .child(cell(80.0).child(num(if r.lapses > 0 {
                    format!("{} · {}L", r.reps, r.lapses)
                } else {
                    r.reps.to_string()
                })))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    if ev.click_count() >= 2 {
                        this.open_edit(key.clone(), Screen::Browse, window, cx);
                    } else {
                        this.select_card(id.clone(), cx);
                    }
                }));
            if selected {
                row = row.bg(p.hover);
            }
            table = table.child(row);
        }
        let mut body = div().flex().gap(px(24.0)).items_start().child(table);
        if let Some((shown, images)) = &self.browse.preview {
            let ctx = Ctx {
                images: images.clone(),
                ..Ctx::plain(*p, 300.0)
            };
            let key = shown.note_key.clone();
            body = body.child(
                div()
                    .w(px(360.0))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(card::chrome(shown.deck_title.clone(), &shown.card, card::face(&shown.card, &ctx), p))
                    .child(div().child(
                        ui::button("edit-note", "Edit note", Btn::Default, Size::Sm, p).on_click(cx.listener(
                            move |this, _, window, cx| this.open_edit(key.clone(), Screen::Browse, window, cx),
                        )),
                    )),
            );
        }
        col = col.child(body);
        page("browse", true, col)
    }
}
