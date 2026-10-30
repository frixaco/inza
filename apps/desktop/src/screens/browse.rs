//! Browse: search note text, filter by state (tabs with counts) and deck.
//! The selected card shows on the right; ↑ ↓ move, ← → change the tab
//! (design system B.4), ↵ or a double click opens the note editor, S
//! suspends or unsuspends.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use inza_core::render::Side;
use inza_core::sched::{Due, Phase};
use inza_core::{CardRow, SearchQuery, ShownCard};

use crate::app::{Navigate, Route};
use crate::card::{self, Ctx};
use crate::state::{AppState, StateEvent, lock};
use crate::theme::{AppTheme, FONT_MONO, Palette};
use crate::ui::{self, Badge, Btn, Size};

actions!(
    browse,
    [
        SelectPrevious,
        SelectNext,
        PreviousTab,
        NextTab,
        OpenNote,
        ToggleSuspend
    ]
);

const ROW_HEIGHT: f32 = 44.0;

/// Typing in the search searches when the keys pause this long: each
/// search reads every card, and one search per key would queue them.
const SEARCH_AFTER: std::time::Duration = std::time::Duration::from_millis(200);

/// The state tabs. A card is in exactly one of New, Learning, Review
/// (by phase); Suspended is across them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    All,
    New,
    Learning,
    Review,
    Suspended,
}

const TABS: [(Tab, &str); 5] = [
    (Tab::All, "All"),
    (Tab::New, "New"),
    (Tab::Learning, "Learning"),
    (Tab::Review, "Review"),
    (Tab::Suspended, "Suspended"),
];

impl Tab {
    /// The core's `StateFilter` rules, applied to rows already read.
    fn contains(self, r: &CardRow) -> bool {
        match self {
            Tab::All => true,
            Tab::New => r.phase == Phase::New,
            Tab::Learning => matches!(r.phase, Phase::Learning | Phase::Relearning),
            Tab::Review => r.phase == Phase::Review,
            Tab::Suspended => r.suspended,
        }
    }
}

pub struct BrowseView {
    state: Entity<AppState>,
    focus: FocusHandle,
    input: Entity<InputState>,
    deck: Option<String>,
    tab: Tab,
    /// Every card that matches the search and deck.
    rows: Vec<CardRow>,
    /// Indices into `rows` in the current tab.
    shown: Vec<usize>,
    /// An index into `shown`.
    selected: Option<usize>,
    preview: Option<(ShownCard, HashMap<String, Arc<RenderImage>>)>,
    scroll: UniformListScrollHandle,
    error: Option<String>,
    search: Task<()>,
    _subs: [Subscription; 2],
}

impl BrowseView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search note text"));
        let subs = [
            cx.subscribe_in(
                &input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => this.search_soon(cx),
                    // ↵ in the search goes to the list.
                    InputEvent::PressEnter { .. } => {
                        this.focus.focus(window, cx);
                        if this.selected.is_none() {
                            this.select(0, cx);
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe(&state, |this, _, ev: &StateEvent, cx| {
                if matches!(ev, StateEvent::Synced) {
                    this.reload(cx);
                }
            }),
        ];
        BrowseView {
            state,
            focus: cx.focus_handle(),
            input,
            deck: None,
            tab: Tab::All,
            rows: Vec::new(),
            shown: Vec::new(),
            selected: None,
            preview: None,
            scroll: UniformListScrollHandle::new(),
            error: None,
            search: Task::ready(()),
            _subs: subs,
        }
    }

    #[cfg(test)]
    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    #[cfg(test)]
    pub fn selected_card(&self) -> Option<&str> {
        self.selected_row().map(|r| r.card_id.as_str())
    }

    /// Cards in the list (the search, deck, and tab).
    #[cfg(any(test, feature = "screenshot"))]
    pub fn shown_count(&self) -> usize {
        self.shown.len()
    }

    #[cfg(test)]
    pub fn tab_name(&self) -> &'static str {
        TABS.iter()
            .find(|(t, _)| *t == self.tab)
            .map_or("", |(_, n)| n)
    }

    #[cfg(any(test, feature = "screenshot"))]
    pub fn search_input(&self) -> Entity<InputState> {
        self.input.clone()
    }

    /// Scrolls the list to a row (the bench).
    #[cfg(feature = "screenshot")]
    pub fn scroll_to(&mut self, row: usize, cx: &mut Context<Self>) {
        let row = row.min(self.shown.len().saturating_sub(1));
        self.scroll.scroll_to_item(row, ScrollStrategy::Top);
        cx.notify();
    }

    /// ↓ (the bench).
    #[cfg(feature = "screenshot")]
    pub fn select_next(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    /// Opened: the search has the focus, the list is fresh.
    pub fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload(cx);
        self.input.update(cx, |i, cx| i.focus(window, cx));
    }

    pub fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// The deck the list shows; [`activate`](Self::activate) or
    /// [`reload`](Self::reload) reads it (each search reads every card, so
    /// opening Browse on a deck searches once, not twice).
    pub fn set_deck(&mut self, deck: Option<String>) {
        self.deck = deck;
    }

    /// Searches when the typing pauses ([`SEARCH_AFTER`]).
    fn search_soon(&mut self, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(SEARCH_AFTER);
        self.search = cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| this.reload(cx)).ok();
        });
    }

    /// Reads the cards again off the main thread (each search reads every
    /// card), keeping the selected card if it still shows. A newer search
    /// replaces one that has not finished.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        let q = SearchQuery {
            deck: self.deck.clone(),
            text: (!text.is_empty()).then_some(text),
            ..SearchQuery::default()
        };
        let store = self.state.read(cx).store_handle();
        let search = cx
            .background_executor()
            .spawn(async move {
                lock(&store)
                    .search(&q)
                    .map(|page| page.rows)
                    .map_err(|e| e.to_string())
            });
        self.search = cx.spawn(async move |this, cx| {
            let r = search.await;
            this.update(cx, |this, cx| this.show(r, cx)).ok();
        });
    }

    fn show(&mut self, r: Result<Vec<CardRow>, String>, cx: &mut Context<Self>) {
        let selected = self.selected_row().map(|r| r.card_id.clone());
        match r {
            Ok(rows) => {
                self.rows = rows;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
        self.filter();
        let again =
            selected.and_then(|id| self.shown.iter().position(|&i| self.rows[i].card_id == id));
        match again {
            Some(i) => self.select(i, cx),
            None => {
                self.selected = None;
                self.preview = None;
            }
        }
        cx.notify();
    }

    fn filter(&mut self) {
        let tab = self.tab;
        self.shown = (0..self.rows.len())
            .filter(|&i| tab.contains(&self.rows[i]))
            .collect();
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.selected = None;
        self.preview = None;
        self.filter();
        cx.notify();
    }

    /// ← and →: the tab before or after, stopping at the ends.
    fn step_tab(&mut self, by: isize, cx: &mut Context<Self>) {
        let at = TABS.iter().position(|(t, _)| *t == self.tab).unwrap_or(0);
        let next = (at as isize + by).clamp(0, TABS.len() as isize - 1) as usize;
        if next != at {
            self.set_tab(TABS[next].0, cx);
        }
    }

    fn selected_row(&self) -> Option<&CardRow> {
        self.selected
            .and_then(|i| self.shown.get(i))
            .map(|&i| &self.rows[i])
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(&row) = self.shown.get(index) else {
            return;
        };
        let card_id = self.rows[row].card_id.clone();
        self.selected = Some(index);
        self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        self.preview = self.state.update(cx, |state, cx| {
            let shown = state.store().show_card(&card_id, Side::Back).ok()?;
            let images = state.card_images(&shown, cx);
            Some((shown, images))
        });
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.shown.len();
        if n == 0 {
            return;
        }
        let next = match self.selected {
            None => 0,
            Some(i) => (i as isize + by).clamp(0, n as isize - 1) as usize,
        };
        self.select(next, cx);
    }

    fn open_note(&mut self, _: &OpenNote, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = self.selected_row() {
            window.dispatch_action(Box::new(Navigate(Route::Edit(r.note_key.clone()))), cx);
        }
    }

    fn toggle_suspend(&mut self, _: &ToggleSuspend, _: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.selected_row() else { return };
        let (id, suspend) = (r.card_id.clone(), !r.suspended);
        let done = self.state.read(cx).store().suspend(&[id], suspend);
        match done {
            Ok(()) => {
                self.state.update(cx, |s, cx| s.changed(cx));
                self.reload(cx);
            }
            Err(e) => {
                self.error = Some(e.to_string());
                cx.notify();
            }
        }
    }

    fn row(&self, index: usize, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let r = &self.rows[self.shown[index]];
        let o = &self.state.read(cx).overview;
        let state = if r.suspended {
            ui::badge("suspended", Badge::Suspended, p)
        } else {
            match r.phase {
                Phase::New => ui::badge("new", Badge::New, p),
                Phase::Review => ui::badge("review", Badge::Review, p),
                _ => ui::badge("learning", Badge::Learn, p),
            }
        };
        let cell = |w: f32| {
            div()
                .w(px(w))
                .flex_none()
                .flex()
                .px(px(12.0))
                .overflow_hidden()
                .whitespace_nowrap()
        };
        let num =
            |s: String| ui::text(s, 13.0, 20.0, FontWeight::NORMAL, p.ink2).font_family(FONT_MONO);
        let empty = r.sort_field.is_empty();
        let mut name = div()
            .flex_1()
            .min_w(px(0.0))
            .px(px(12.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .flex()
            .gap(px(4.0))
            .child(ui::text(
                if empty {
                    r.note_key.clone()
                } else {
                    r.sort_field.clone()
                },
                14.0,
                20.0,
                FontWeight::NORMAL,
                if empty { p.ink3 } else { p.ink },
            ));
        if !r.variant.is_empty() {
            name = name.child(ui::meta(format!("· {}", r.variant), p));
        }
        let hover = p.hover;
        div()
            .debug_selector(|| format!("row {index}"))
            .id(("row", index))
            .w_full()
            .flex()
            .items_center()
            .h(px(ROW_HEIGHT))
            .border_b_1()
            .border_color(p.line)
            .cursor_pointer()
            .when(self.selected == Some(index), |d| d.bg(hover))
            .hover(move |s| s.bg(hover))
            .child(name)
            .child(cell(150.0).child(ui::text(
                o.deck_title(&r.deck_id),
                14.0,
                20.0,
                FontWeight::NORMAL,
                p.ink2,
            )))
            .child(cell(120.0).child(state))
            .child(cell(90.0).child(num(due_text(r.due, ui::now_ms()))))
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
                this.focus.focus(window, cx);
                this.select(index, cx);
                if ev.click_count() >= 2 {
                    this.open_note(&OpenNote, window, cx);
                }
            }))
    }

    fn tabs(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let mut tabs = div().flex().flex_none().border_b_1().border_color(p.line);
        for (i, (tab, label)) in TABS.into_iter().enumerate() {
            let on = self.tab == tab;
            let count = self.rows.iter().filter(|r| tab.contains(r)).count();
            let color = match tab {
                Tab::All => p.ink2,
                Tab::New => p.easy_ink,
                Tab::Learning => p.again_ink,
                Tab::Review => p.good_ink,
                Tab::Suspended => p.ink3,
            };
            let ink = p.ink;
            tabs = tabs.child(
                div()
                    .id(("tab", i))
                    .h(px(44.0))
                    .px(px(7.0))
                    .mb(px(-1.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .border_b_2()
                    .border_color(if on { p.ink } else { transparent_black() })
                    .cursor_pointer()
                    .child(ui::text(
                        label,
                        15.0,
                        20.0,
                        FontWeight::MEDIUM,
                        if on { p.ink } else { p.ink3 },
                    ))
                    .child(ui::text(
                        ui::fmt_int(count as u32),
                        13.0,
                        18.0,
                        FontWeight::MEDIUM,
                        color,
                    ))
                    .hover(move |s| s.text_color(ink))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx))),
            );
        }
        tabs
    }
}

/// The Due column: a new card's position, else when it is due.
fn due_text(due: Due, now_ms: i64) -> String {
    match due {
        Due::New { position } => format!("#{}", position + 1),
        Due::At { ms } if ms <= now_ms => "now".into(),
        Due::At { ms } => format!("in {}", ui::fmt_secs((ms - now_ms) as f64 / 1000.0)),
        Due::Day { day } => format!("day {day}"),
    }
}

impl Focusable for BrowseView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BrowseView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let mut head = ui::page_head("Browse", &p);
        if let Some(d) = &self.deck {
            let title = self.state.read(cx).overview.deck_title(d);
            head = head.child(ui::badge(title, Badge::Neutral, &p)).child(
                ui::button("all-decks", "All decks", Btn::Ghost, Size::Sm, &p).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.set_deck(None);
                        this.reload(cx);
                    }),
                ),
            );
        }
        let th = |s: &'static str, w: Option<f32>| {
            let d = ui::legend(s, &p).px(px(12.0)).py(px(8.0));
            match w {
                Some(w) => d.w(px(w)).flex_none(),
                None => d.flex_1().min_w(px(0.0)),
            }
        };
        let header = div()
            .flex()
            .flex_none()
            .border_b_1()
            .border_color(p.line)
            .child(th("Card", None))
            .child(th("Deck", Some(150.0)))
            .child(th("State", Some(120.0)))
            .child(th("Due", Some(90.0)))
            .child(th("Interval", Some(80.0)))
            .child(th("Reviews", Some(80.0)));
        let list: AnyElement = if self.shown.is_empty() {
            div()
                .pt(px(16.0))
                .child(ui::body("No cards match.", &p))
                .into_any_element()
        } else {
            uniform_list(
                "cards",
                self.shown.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let p = AppTheme::palette(cx);
                    range.map(|i| this.row(i, &p, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .debug_selector(|| "cards".into())
            .flex_1()
            .into_any_element()
        };
        let table = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .child(header)
            .child(list);
        let mut body = div()
            .flex()
            .flex_1()
            .min_h(px(0.0))
            .gap(px(24.0))
            .child(table);
        if let Some((shown, images)) = &self.preview {
            let ctx = Ctx {
                images: images.clone(),
                ..Ctx::plain(p, 300.0)
            };
            let note = shown.note_key.clone();
            let suspended = self.selected_row().is_some_and(|r| r.suspended);
            body = body.child(
                div()
                    .id("preview")
                    .w(px(360.0))
                    .flex_none()
                    .h_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .pb(px(24.0))
                    .child(card::chrome(
                        shown.deck_title.clone(),
                        &shown.card,
                        card::face(&shown.card, &ctx),
                        &p,
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(ui::hint_side(
                                ui::button("edit-note", "Edit note", Btn::Default, Size::Sm, &p)
                                    .on_click(move |_, window, cx| {
                                        window.dispatch_action(
                                            Box::new(Navigate(Route::Edit(note.clone()))),
                                            cx,
                                        )
                                    }),
                                "↵",
                                &p,
                            ))
                            .child(ui::hint_side(
                                ui::button(
                                    "suspend",
                                    if suspended { "Unsuspend" } else { "Suspend" },
                                    Btn::Ghost,
                                    Size::Sm,
                                    &p,
                                )
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(ToggleSuspend), cx)
                                }),
                                "S",
                                &p,
                            )),
                    ),
            );
        }
        let mut col = div()
            .w_full()
            .max_w(px(1080.0))
            .h_full()
            .px(px(24.0))
            .pt(px(32.0))
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(head)
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .child(Input::new(&self.input).h(px(44.0))),
            )
            .child(self.tabs(&p, cx));
        if let Some(e) = &self.error {
            col = col.child(ui::error_text(e.clone(), &p));
        }
        div()
            .key_context("Browse")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, _, cx| this.step_tab(-1, cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.step_tab(1, cx)))
            .on_action(cx.listener(Self::open_note))
            .on_action(cx.listener(Self::toggle_suspend))
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .justify_center()
            .child(col.child(body))
    }
}

#[cfg(test)]
mod tests {
    use inza_core::sched::Due;

    use super::due_text;

    #[test]
    fn due_reads_as_position_time_or_day() {
        let now = 1_000_000;
        assert_eq!(due_text(Due::New { position: 0 }, now), "#1");
        assert_eq!(due_text(Due::At { ms: now - 5 }, now), "now");
        assert_eq!(due_text(Due::At { ms: now + 600_000 }, now), "in 10m");
        assert_eq!(due_text(Due::Day { day: 20000 }, now), "day 20000");
    }
}
