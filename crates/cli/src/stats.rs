//! `inza stats`: counts, today's answers, the streak, a heatmap of recent
//! weeks, retention, and a forecast.

use inza_core::{DayReviews, Stats, StudyFilter};

use crate::Ctx;
use crate::error::Result;
use crate::output::Ansi;
use crate::text::count;

/// The weeks in the heatmap, as in the design system (B.9).
const HEAT_WEEKS: usize = 22;

pub fn run(cx: &mut Ctx, decks: Vec<String>, tags: Vec<String>, days: u32) -> Result {
    let mut s = cx.store()?;
    // An unknown deck is an error, as in `card list --deck`, not zeros.
    for d in &decks {
        s.deck(d)?;
    }
    let st = s.stats(&StudyFilter { decks, tags }, days)?;
    cx.out.emit(&st, |a| stats_text(&st, a, light_terminal()));
    Ok(())
}

fn stats_text(v: &Stats, a: Ansi, light: bool) -> String {
    let d = &v.due;
    let mut t = vec![
        format!(
            "{}  {} new · {} learning · {} review",
            a.bold("Due today  "),
            d.new,
            d.learning,
            d.review
        ),
        format!(
            "{}  {} · {} new · {} learning · {} review · {} suspended · {} archived",
            a.bold("Cards      "),
            v.total_cards,
            v.new_cards,
            v.learning_cards,
            v.review_cards,
            v.suspended_cards,
            v.archived_cards
        ),
        format!(
            "{}  {} in {} min",
            a.bold("Today      "),
            count(v.reviews_today as usize, "answer"),
            v.time_today_ms / 60_000
        ),
        format!(
            "{}  {}",
            a.bold("Streak     "),
            count(v.streak_days as usize, "day")
        ),
        format!(
            "{}  {} in all",
            a.bold("Reviews    "),
            count(v.total_reviews as usize, "review")
        ),
    ];
    let r = &v.retention;
    if let Some(all) = r.retention {
        let pct = |x: Option<f32>| x.map_or("-".to_string(), |x| format!("{:.1}%", x * 100.0));
        t.push(format!(
            "{}  {} (young {}, mature {}; last 30 days)",
            a.bold("Retention  "),
            pct(Some(all)),
            pct(r.young_retention),
            pct(r.mature_retention)
        ));
    }
    if !v.forecast.is_empty() {
        let days: Vec<String> = v
            .forecast
            .iter()
            .take(14)
            .map(|f| (f.learning + f.review).to_string())
            .collect();
        t.push(format!("{}  {}", a.bold("Due by day "), days.join(" ")));
    }
    if v.total_reviews > 0 {
        t.push(String::new());
        t.extend(heatmap(&v.reviews_per_day, a, light));
    }
    t.join("\n")
}

/// The ReviewHeatmap (design system B.9) in text: one column per week,
/// Monday at the top, oldest first, the last column this week. With
/// colour, each day is a square in its heat colour and today has an
/// orange ground (the design's ring); without, the heat is a character
/// from `·` (no reviews) to `█`. The days after today stay empty.
fn heatmap(days: &[DayReviews], a: Ansi, light: bool) -> Vec<String> {
    let Some(today) = days.last().map(|d| d.day) else {
        return Vec::new();
    };
    let levels = heat_levels(days);
    let level = |day: i32| {
        days.binary_search_by_key(&day, |d| d.day)
            .map_or(0, |i| levels[i])
    };
    // Day 0 (1970-01-01) was a Thursday: row 3 with Monday as row 0.
    let row = |day: i32| (day + 3).rem_euclid(7);
    let first = today - row(today) - 7 * (HEAT_WEEKS as i32 - 1);
    let palette = if light { LIGHT } else { DARK };
    let cell = |lvl: usize, today: bool| {
        if !a.on {
            return PLAIN[lvl].to_string();
        }
        let ground = if today { ";48;5;202" } else { "" };
        a.sgr(&format!("38;5;{}{ground}", palette[lvl]), "■")
    };
    let mut lines = vec![a.bold(&format!("Last {HEAT_WEEKS} weeks"))];
    for (r, name) in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
        .iter()
        .enumerate()
    {
        let mut line = format!("  {}", a.dim(name));
        for w in 0..HEAT_WEEKS as i32 {
            let day = first + 7 * w + r as i32;
            if day > today {
                break;
            }
            line.push(' ');
            line.push_str(&cell(level(day), day == today));
        }
        lines.push(line);
    }
    let scale: Vec<String> = (0..5).map(|l| cell(l, false)).collect();
    lines.push(format!(
        "     {} {} {}",
        a.dim("Less"),
        scale.join(" "),
        a.dim("More")
    ));
    lines
}

/// The heat of each day (design system A.3): 0 without reviews, else the
/// quartile (1–4) of the learner's own days with reviews that the day's
/// count reaches; the busiest days are 4. As on web.
fn heat_levels(days: &[DayReviews]) -> Vec<usize> {
    let mut busy: Vec<u32> = days.iter().map(|d| d.reviews).filter(|&n| n > 0).collect();
    busy.sort_unstable();
    days.iter()
        .map(|d| match d.reviews {
            0 => 0,
            n => (4 * busy.partition_point(|&x| x <= n)).div_ceil(busy.len()),
        })
        .collect()
}

/// The heat characters without colour, from no reviews to the most.
const PLAIN: [&str; 5] = ["·", "░", "▒", "▓", "█"];
/// The heat tokens (design-system/tokens.css, `--heat-0` … `--heat-4`) as
/// the nearest greys of the 256-colour palette, which every colour
/// terminal has: dark #121211 #3a3936 #615f59 #9a968e #eeebe4, light
/// #e7e5e0 #cfcbc3 #a19d94 #6c6861 #1c1b19. Today's ground, colour 202
/// (#ff5f00), is the orange accent (#ff5a00).
const DARK: [u8; 5] = [233, 237, 241, 246, 255];
const LIGHT: [u8; 5] = [254, 252, 247, 242, 234];

/// A light terminal, by `COLORFGBG` ("15;0": white on black) where the
/// terminal sets it; else dark, the common case.
fn light_terminal() -> bool {
    std::env::var("COLORFGBG")
        .ok()
        .and_then(|v| v.rsplit(';').next()?.parse::<u8>().ok())
        .is_some_and(|bg| bg == 7 || bg >= 9)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Wednesday: day 0 was a Thursday.
    const WED: i32 = 20397;

    fn days(reviews: &[(i32, u32)]) -> Vec<DayReviews> {
        (WED - 364..=WED)
            .map(|day| DayReviews {
                day,
                reviews: reviews.iter().find(|r| r.0 == day).map_or(0, |r| r.1),
            })
            .collect()
    }

    #[test]
    fn heat_is_the_quartile_of_the_learners_own_days() {
        let d = days(&[(WED, 10), (WED - 1, 3), (WED - 2, 2), (WED - 300, 1)]);
        let l = heat_levels(&d);
        assert_eq!(&l[l.len() - 3..], &[2, 3, 4]);
        assert_eq!(l[364 - 300], 1);
        assert_eq!(l.iter().filter(|&&x| x == 0).count(), 361);
        // Ties share the higher quartile: of 5, 5, 1 the fives are 4.
        let d = days(&[(WED, 5), (WED - 1, 5), (WED - 2, 1)]);
        assert_eq!(&heat_levels(&d)[362..], &[2, 4, 4]);
    }

    #[test]
    fn plain_heatmap_has_a_column_per_week_and_stops_at_today() {
        // Today (Wednesday) 10, Tuesday 3, Monday 2; the Sunday before 1;
        // a day before the 22 weeks counts for the quartiles only.
        let d = days(&[
            (WED, 10),
            (WED - 1, 3),
            (WED - 2, 2),
            (WED - 3, 1),
            (WED - 200, 40),
        ]);
        let h = heatmap(&d, Ansi { on: false }, false);
        let dots = |n: usize| vec!["·"; n].join(" ");
        assert_eq!(h[0], "Last 22 weeks");
        // Of the busy days 1 2 3 10 40: 1 is level 1, 2 is 2, 3 is 3,
        // 10 is 4.
        assert_eq!(h[1], format!("  Mo {} ▒", dots(21)));
        assert_eq!(h[2], format!("  Tu {} ▓", dots(21)));
        assert_eq!(h[3], format!("  We {} █", dots(21)));
        assert_eq!(h[4], format!("  Th {}", dots(21)));
        assert_eq!(h[7], format!("  Su {} ░", dots(20)));
        assert_eq!(h[8], "     Less · ░ ▒ ▓ █ More");
        assert_eq!(h.len(), 9);
    }

    #[test]
    fn colour_heatmap_uses_the_heat_greys_and_rings_today() {
        let d = days(&[(WED, 1), (WED - 7, 9)]);
        let h = heatmap(&d, Ansi { on: true }, false);
        let we = &h[3];
        // Last week's Wednesday is the busiest (dark heat-4, colour 255);
        // today (level 2, colour 241) has the orange ground.
        assert!(
            we.ends_with("\x1b[38;5;255m■\x1b[0m \x1b[38;5;241;48;5;202m■\x1b[0m"),
            "{we:?}"
        );
        assert!(h[1].contains("\x1b[38;5;233m■"), "{:?}", h[1]);
        let light = heatmap(&d, Ansi { on: true }, true);
        assert!(light[3].contains("\x1b[38;5;234m■"), "{:?}", light[3]);
    }
}
