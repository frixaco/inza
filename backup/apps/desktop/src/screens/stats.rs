//! Stats of one deck or all: today, cards by state, true retention of the
//! last 30 days, the 30-day forecast (the web app's Stats page), and the
//! reviews of the last year with the streak (ReviewHeatmap, design system
//! B.9).

use std::rc::Rc;

use gpui_kit::*;
use inza_core::{DayReviews, Stats, StudyFilter};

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
    heat_scroll: ScrollHandle,
    /// The heatmap opens scrolled to today: set until it is laid out.
    to_today: bool,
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
            heat_scroll: ScrollHandle::new(),
            to_today: true,
            _sub: sub,
        };
        view.reload(cx);
        view
    }

    /// The streak, the days of the heatmap, and whether it scrolled to
    /// today, for tests.
    #[cfg(test)]
    pub fn history(&self) -> Option<(u32, usize, bool)> {
        let s = self.stats.as_ref().ok()?;
        let scrolled = self.heat_scroll.offset().x < px(0.0);
        Some((s.streak_days, s.reviews_per_day.len(), scrolled))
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
            .map_err(|e| self.state.read(cx).problem("read the stats", &e));
        self.to_today = true;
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
fn study_time(ms: u64) -> String {
    let m = (ms as f64 / 60_000.0).round();
    if m < 60.0 {
        format!("{m} min")
    } else {
        format!("{:.1} h", m / 60.0)
    }
}

/// The heat level (0–4) of each day: 0 without reviews, else its quartile
/// among the days with reviews (the busiest day is 4), as on web, the CLI,
/// iOS and Android.
fn heat_levels(days: &[DayReviews]) -> Vec<u8> {
    let mut busy: Vec<_> = days.iter().map(|d| d.reviews).filter(|&n| n > 0).collect();
    busy.sort_unstable();
    days.iter()
        .map(|d| match d.reviews {
            0 => 0,
            n => (4 * busy.partition_point(|&x| x <= n)).div_ceil(busy.len()) as u8,
        })
        .collect()
}

/// The ReviewHeatmap (B.9): today, the streak, retention, and all reviews
/// over the reviews of each day of the last year.
fn history(s: &Stats, scroll: &ScrollHandle, p: &Palette) -> Div {
    let days = &s.reviews_per_day;
    let weeks = days
        .first()
        .map_or(0, |d| ui::heatmap_weeks(d.day, days.len()));
    let mut section = ui::section("Review history", None, p).child(ui::stats([
        ui::stat("Today", format::number(s.reviews_today), Some(p.ink), p),
        ui::stat(
            "Streak",
            format!("{} d", format::number(s.streak_days)),
            Some(p.ink),
            p,
        ),
        ui::stat(
            "Retention",
            pct(s.retention.retention),
            s.retention.retention.map(|_| p.good_ink),
            p,
        ),
        ui::stat("Reviews", format::number(s.total_reviews), Some(p.ink), p),
    ]));
    if let Some(first) = days.first() {
        section = section
            .child(ui::heatmap(scroll, first.day, &heat_levels(days), p))
            .child(ui::heatmap_legend(format!("{weeks} weeks"), p));
    }
    section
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
            ui::stat("Time", study_time(s.time_today_ms), Some(p.ink), p),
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        // The heatmap opens at its end, this week. GPUI scrolls
        // to a column only once the grid was laid out: until then, ask
        // again on the next frame.
        if self.to_today
            && let Ok(s) = &self.stats
            && let Some(first) = s.reviews_per_day.first()
        {
            let weeks = ui::heatmap_weeks(first.day, s.reviews_per_day.len());
            self.heat_scroll.scroll_to_item(weeks);
            if self.heat_scroll.bounds_for_item(0).is_some() {
                self.to_today = false;
            } else {
                cx.defer_in(window, |_, _, cx| cx.notify());
            }
        }
        let mut col = div().child(ui::page_head("Stats", &p).child(self.deck_select(&p, cx)));
        col = match &self.stats {
            Ok(s) => col
                .child(history(s, &self.heat_scroll, &p))
                .children(sections(s, &p)),
            Err(e) => col.child(ui::error_notice(e.clone(), &p)),
        };
        ui::page("stats", col).track_focus(&self.focus)
    }
}

#[cfg(test)]
mod tests {
    use super::{DayReviews, heat_levels, study_time};

    /// No reviews is level 0; else the quartile among the days with
    /// reviews, the busiest day 4 (the same cases as web's heatLevels).
    #[test]
    fn heat_levels_are_quartiles_of_the_days_with_reviews() {
        let levels = |counts: &[u32]| {
            let days: Vec<_> = counts
                .iter()
                .map(|&reviews| DayReviews { day: 0, reviews })
                .collect();
            heat_levels(&days)
        };
        assert_eq!(
            levels(&[0, 8, 1, 7, 2, 6, 3, 5, 4, 0]),
            [0, 4, 1, 4, 1, 3, 2, 3, 2, 0]
        );
        // Most days are light and one is very busy: the light days still
        // take the upper quartiles (a quarter of the busiest day gives 1).
        assert_eq!(levels(&[1, 1, 1, 100]), [3, 3, 3, 4]);
        assert_eq!(levels(&[0, 0, 3]), [0, 0, 4]);
        assert_eq!(levels(&[5, 0, 5]), [4, 0, 4]);
        assert_eq!(levels(&[0, 0]), [0, 0]);
    }

    #[test]
    fn time_reads_in_minutes_then_hours() {
        assert_eq!(study_time(0), "0 min");
        assert_eq!(study_time(89_000), "1 min");
        assert_eq!(study_time(59 * 60_000), "59 min");
        assert_eq!(study_time(60 * 60_000), "1.0 h");
        assert_eq!(study_time(95 * 60_000), "1.6 h");
    }
}
