//! `inza stats`: counts, today's answers, retention, and a forecast.

use inza_core::{Stats, StudyFilter};

use crate::Ctx;
use crate::error::Result;
use crate::output::Ansi;
use crate::text::count;

pub fn run(cx: &mut Ctx, decks: Vec<String>, tags: Vec<String>, days: u32) -> Result {
    let mut s = cx.store()?;
    // An unknown deck is an error, as in `card list --deck`, not zeros.
    for d in &decks {
        s.deck(d)?;
    }
    let st = s.stats(&StudyFilter { decks, tags }, days)?;
    cx.out.emit(&st, |a| stats_text(&st, a));
    Ok(())
}

fn stats_text(v: &Stats, a: Ansi) -> String {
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
    t.join("\n")
}
