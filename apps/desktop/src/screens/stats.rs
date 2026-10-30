//! Stats of one deck or all: today, cards by state, true retention of the
//! last 30 days, and the 30-day forecast (the web app's Stats page).

use std::rc::Rc;

use gpui_kit::*;
use inza_core::{Stats, StudyFilter};

use crate::format;
use crate::state::{AppState, StateEvent};
use crate::theme::{AppTheme, Palette};
use crate::ui;

const DAYS: u32 = 30;

pub struct StatsView {
    state: Entity<AppState>,
    focus: FocusHandle,
    deck: Option<String>,
    stats: Result<Stats, String>,
    choosing_deck: bool,
    _sub: Subscription,
}

impl StatsView {
    pub fn new(state: Entity<AppState>, deck: Option<String>, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&state, |this, _, ev: &StateEvent, cx| {
            if matches!(ev, StateEvent::Synced) {
                this.reload(cx);
            }
        });
        let mut view = StatsView {
            state,
            focus: cx.focus_handle(),
            deck,
            stats: Err(String::new()),
            choosing_deck: false,
            _sub: sub,
        };
        view.reload(cx);
        view
    }

    #[cfg(test)]
    pub fn reviews_today(&self) -> Option<u32> {
        self.stats.as_ref().ok().map(|s| s.reviews_today)
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let filter = StudyFilter {
            decks: self.deck.iter().cloned().collect(),
            tags: Vec::new(),
        };
        self.stats = self
            .state
            .read(cx)
            .store()
            .stats(&filter, DAYS)
            .map_err(|e| format!("Inza could not read the stats: {e}"));
        cx.notify();
    }

    fn set_deck(&mut self, deck: Option<String>, cx: &mut Context<Self>) {
        self.deck = deck;
        self.choosing_deck = false;
        self.reload(cx);
    }

    fn deck_select(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let o = &self.state.read(cx).overview;
        let title = self
            .deck
            .as_ref()
            .map_or_else(|| "All decks".to_string(), |d| o.deck_title(d));
        let mut options = vec![(
            SharedString::from("All decks"),
            self.deck.is_none(),
            Box::new(cx.listener(|this, _: &ClickEvent, _, cx| this.set_deck(None, cx)))
                as ui::OnClick,
        )];
        for d in &o.decks {
            let id = d.deck.id.clone();
            options.push((
                d.deck.title.clone().into(),
                self.deck.as_ref() == Some(&id),
                Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_deck(Some(id.clone()), cx)
                })),
            ));
        }
        ui::select(
            "deck",
            title,
            240.0,
            self.choosing_deck,
            Rc::new(cx.listener(|this, open: &bool, _, cx| {
                this.choosing_deck = *open;
                cx.notify();
            })),
            options,
            p,
        )
    }
}

fn pct(x: Option<f32>) -> String {
    x.map_or_else(|| "—".into(), |x| format!("{:.1}%", x * 100.0))
}

/// Study time: minutes under an hour, else hours to one decimal.
fn duration(ms: u64) -> String {
    let m = (ms as f64 / 60_000.0).round();
    if m < 60.0 {
        format!("{m} min")
    } else {
        format!("{:.1} h", m / 60.0)
    }
}

fn sections(s: &Stats, p: &Palette) -> Vec<Div> {
    let r = &s.retention;
    let answered = r.young_passed + r.young_failed + r.mature_passed + r.mature_failed;
    let mut cards = ui::section(
        "Cards",
        Some(
            ui::legend(format!("{} in total", format::number(s.total_cards)), p).into_any_element(),
        ),
        p,
    )
    .child(ui::stats([
        ui::stat_count("New", s.new_cards, p.easy_ink, p),
        ui::stat_count("Learning", s.learning_cards, p.again_ink, p),
        ui::stat_count("Review", s.review_cards, p.good_ink, p),
        ui::stat_count("Suspended", s.suspended_cards, p.ink, p),
    ]));
    if s.archived_cards > 0 {
        cards = cards.child(ui::small(
            format!(
                "{} archived cards keep their history and are not studied.",
                format::number(s.archived_cards)
            ),
            p,
        ));
    }
    let total: u32 = s.forecast.iter().map(|f| f.learning + f.review).sum();
    let max = s
        .forecast
        .iter()
        .map(|f| f.learning + f.review)
        .max()
        .unwrap_or(0)
        .max(1);
    let mut bars = div().flex().items_end().gap(px(3.0)).h(px(120.0));
    for (i, f) in s.forecast.iter().enumerate() {
        let n = f.learning + f.review;
        bars = bars.child(
            div().flex_1().h_full().flex().items_end().child(
                div()
                    .w_full()
                    .h(relative(n as f32 / max as f32))
                    .min_h(px(1.0))
                    .rounded_t(px(2.0))
                    .bg(if i == 0 { p.ink } else { p.heat3 }),
            ),
        );
    }
    vec![
        ui::section("Today", None, p).child(ui::stats([
            ui::stat("Reviews", format::number(s.reviews_today), Some(p.ink), p),
            ui::stat("Time", duration(s.time_today_ms), Some(p.ink), p),
            ui::stat(
                "Due now",
                format::number(s.due.learning + s.due.review),
                Some(p.ink),
                p,
            ),
            ui::stat_count("New left", s.due.new, p.easy_ink, p),
        ])),
        cards,
        ui::section(
            "Retention",
            Some(ui::legend("reviews of the last 30 days", p).into_any_element()),
            p,
        )
        .child(ui::stats([
            ui::stat("All", pct(r.retention), r.retention.map(|_| p.good_ink), p),
            ui::stat(
                "Young",
                pct(r.young_retention),
                r.young_retention.map(|_| p.ink),
                p,
            ),
            ui::stat(
                "Mature",
                pct(r.mature_retention),
                r.mature_retention.map(|_| p.ink),
                p,
            ),
            ui::stat("Answered", format::number(answered), Some(p.ink), p),
        ])),
        ui::section(
            "Forecast",
            Some(
                ui::legend(format!("{} due in {DAYS} days", format::number(total)), p)
                    .into_any_element(),
            ),
            p,
        )
        .child(bars)
        .child(
            div()
                .flex()
                .justify_between()
                .child(ui::legend("Today", p))
                .child(ui::legend(format!("{DAYS} days"), p)),
        ),
    ]
}

impl Focusable for StatsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for StatsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let mut col = div().child(ui::page_head("Stats", &p).child(self.deck_select(&p, cx)));
        col = match &self.stats {
            Ok(s) => col.children(sections(s, &p)),
            Err(e) => col.child(ui::error_notice(e.clone(), &p)),
        };
        div()
            .track_focus(&self.focus)
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(ui::page("stats", false, col))
    }
}

#[cfg(test)]
mod tests {
    use super::duration;

    #[test]
    fn time_reads_in_minutes_then_hours() {
        assert_eq!(duration(0), "0 min");
        assert_eq!(duration(89_000), "1 min");
        assert_eq!(duration(59 * 60_000), "59 min");
        assert_eq!(duration(60 * 60_000), "1.0 h");
        assert_eq!(duration(95 * 60_000), "1.6 h");
    }
}
