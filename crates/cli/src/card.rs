//! `inza card`, `inza stats`, and `inza optimize`.

use inza_core::render::Side;
use inza_core::sched::{DueDateSpec, Grade, Phase, RepositionSpec, Schedule};
use inza_core::{CardRow, SearchQuery, ShownCard, StateFilter, Stats, StudyFilter};
use serde::Serialize;
use serde_json::json;

use crate::Ctx;
use crate::cli::{CardCmd, StateArg};
use crate::error::{Error, Result};
use crate::output::Ansi;
use crate::paint::Paint;
use crate::text::{ago, count, due, now_ms, span, table, truncate};

pub fn run(cx: &mut Ctx, c: CardCmd) -> Result {
    match c {
        CardCmd::List {
            deck,
            tag,
            text,
            state,
            note_type,
            archived,
            offset,
            limit,
        } => {
            let q = SearchQuery {
                deck,
                tags: tag,
                text,
                state: state.map(|s| match s {
                    StateArg::New => StateFilter::New,
                    StateArg::Learning => StateFilter::Learning,
                    StateArg::Review => StateFilter::Review,
                    StateArg::Due => StateFilter::Due,
                    StateArg::Suspended => StateFilter::Suspended,
                    StateArg::Buried => StateFilter::Buried,
                    StateArg::Archived => StateFilter::Archived,
                }),
                note_type,
                include_archived: archived,
                offset,
                limit,
            };
            let mut s = cx.store()?;
            let rows = s.search(&q)?.rows;
            let today = s.today()?.today;
            cx.out.emit(&rows, |a| card_table(&rows, today, a));
        }
        CardCmd::Show { card, back } => {
            let mut s = cx.store()?;
            let side = if back { Side::Back } else { Side::Front };
            let shown = s.show_card(&card, side)?;
            // On the back, show what a typed answer expects.
            let text = Paint {
                open_hint: true,
                ..Paint::default()
            }
            .card(&shown.card);
            #[derive(Serialize)]
            struct Shown<'a> {
                text: String,
                #[serde(flatten)]
                shown: &'a ShownCard,
            }
            cx.out.emit(
                &Shown {
                    text,
                    shown: &shown,
                },
                |a| {
                    let p = Paint {
                        ansi: a,
                        open_hint: true,
                        typed: None,
                    };
                    format!("{}\n\n{}", a.dim(&shown.card_id), p.card(&shown.card))
                },
            );
        }
        CardCmd::History { card } => {
            let mut s = cx.store()?;
            let rows = s.card_history(&card)?;
            let today = s.today()?.today;
            #[derive(Serialize)]
            struct Answer {
                time_ms: i64,
                grade: Option<Grade>,
                schedule: Schedule,
                /// False when the answer was undone.
                live: bool,
            }
            let answers: Vec<Answer> = rows
                .into_iter()
                .map(|(time_ms, grade, schedule, live)| Answer {
                    time_ms,
                    grade: Grade::from_number(u32::from(grade)),
                    schedule,
                    live,
                })
                .collect();
            cx.out.emit(&answers, |a| {
                if answers.is_empty() {
                    return format!("{card} has no answers.");
                }
                let now = now_ms();
                let rows: Vec<Vec<String>> = answers
                    .iter()
                    .map(|x| {
                        let mut grade = x.grade.map_or("?", grade_name).to_string();
                        if !x.live {
                            grade.push_str(" (undone)");
                        }
                        vec![
                            ago(x.time_ms, now),
                            grade,
                            phase_name(x.schedule.phase).into(),
                            interval(&x.schedule),
                            due(&x.schedule.due, today, now),
                        ]
                    })
                    .collect();
                table(&["ANSWERED", "GRADE", "STATE", "INTERVAL", "DUE"], &rows, a)
            });
        }
        CardCmd::Suspend { cards } => {
            cx.store()?.suspend(&cards, true)?;
            done(cx, &cards, "Suspended", "suspended");
        }
        CardCmd::Unsuspend { cards } => {
            cx.store()?.suspend(&cards, false)?;
            done(cx, &cards, "Unsuspended", "unsuspended");
        }
        CardCmd::Bury { cards } => {
            cx.store()?.bury(&cards)?;
            done(cx, &cards, "Buried until tomorrow:", "buried");
        }
        CardCmd::Unbury { cards } => {
            cx.store()?.unbury(&cards)?;
            done(cx, &cards, "Unburied", "unburied");
        }
        CardCmd::Forget {
            cards,
            reset_counts,
        } => {
            cx.store()?.forget(&cards, reset_counts)?;
            done(cx, &cards, "Made new again:", "forgotten");
        }
        CardCmd::SetDue {
            cards,
            days,
            reset_interval,
        } => {
            let mut spec: DueDateSpec = days
                .parse()
                .map_err(|e| Error::usage(format!("--days {days}: {e}")))?;
            spec.reset_interval |= reset_interval;
            cx.store()?.set_due(&cards, spec)?;
            let when = if spec.min_days == spec.max_days {
                count(spec.min_days as usize, "day")
            } else {
                format!("{}-{} days", spec.min_days, spec.max_days)
            };
            done(cx, &cards, &format!("Due in {when}:"), "rescheduled");
        }
        CardCmd::DeleteHistory { cards, yes } => {
            if !yes {
                return Err(Error::usage(format!(
                    "deleting the review history of {} needs --yes: it is permanent, on every device, and `inza undo` cannot bring it back",
                    count(cards.len(), "card")
                )));
            }
            cx.store()?.delete_review_history(&cards)?;
            done(
                cx,
                &cards,
                "Deleted the review history of",
                "history_deleted",
            );
        }
        CardCmd::Reposition {
            cards,
            start,
            step,
            shuffle,
            shift,
        } => {
            use std::hash::BuildHasher;
            cx.store()?.reposition(
                &cards,
                RepositionSpec {
                    start,
                    step,
                    randomize: shuffle,
                    seed: std::collections::hash_map::RandomState::new().hash_one(()),
                    shift_existing: shift,
                },
            )?;
            done(cx, &cards, "Repositioned", "repositioned");
        }
    }
    Ok(())
}

fn done(cx: &Ctx, cards: &[String], verb: &str, key: &str) {
    cx.out.emit(&json!({ key: cards }), |_| {
        format!("{verb} {}.", cards.join(", "))
    });
}

pub fn grade_name(g: Grade) -> &'static str {
    match g {
        Grade::Again => "Again",
        Grade::Hard => "Hard",
        Grade::Good => "Good",
        Grade::Easy => "Easy",
    }
}

fn phase_name(p: Phase) -> &'static str {
    match p {
        Phase::New => "new",
        Phase::Learning => "learning",
        Phase::Review => "review",
        Phase::Relearning => "relearning",
    }
}

fn interval(s: &Schedule) -> String {
    if s.interval_days > 0 {
        span(i64::from(s.interval_days) * 86_400_000)
    } else if s.step_secs > 0 {
        span(i64::from(s.step_secs) * 1000)
    } else {
        "-".into()
    }
}

fn card_table(rows: &[CardRow], today: i32, a: Ansi) -> String {
    if rows.is_empty() {
        return "No cards.".into();
    }
    let now = now_ms();
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            let mut state = phase_name(r.phase).to_string();
            for (on, what) in [(r.suspended, "suspended"), (r.buried, "buried")] {
                if on {
                    state.push_str(&format!(", {what}"));
                }
            }
            if r.status != inza_core::RecordStatus::Live {
                state.push_str(&format!(", {}", crate::note::status_name(r.status)));
            }
            vec![
                r.card_id.clone(),
                state,
                due(&r.due, today, now),
                truncate(&r.sort_field, 50),
            ]
        })
        .collect();
    format!(
        "{}\n{}",
        table(&["CARD", "STATE", "DUE", "CONTENT"], &cells, a),
        a.dim(&count(rows.len(), "card"))
    )
}

pub fn stats(cx: &mut Ctx, decks: Vec<String>, tags: Vec<String>, days: u32) -> Result {
    let mut s = cx.store()?;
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

pub fn optimize(cx: &mut Ctx, deck: &str) -> Result {
    let mut s = cx.store()?;
    let preset = s.deck(deck)?.preset;
    let r = s.optimize(&preset)?;
    cx.out.emit(&json!({ "preset": preset, "result": r }), |_| {
        if r.improved {
            format!(
                "Trained on {}: log loss {:.4} → {:.4}. Preset {preset} has the new parameters; `inza sync` sends them.",
                count(r.review_count as usize, "review"),
                r.log_loss_before,
                r.log_loss_after
            )
        } else {
            format!(
                "Trained on {}: no improvement (log loss {:.4}). The parameters stay.",
                count(r.review_count as usize, "review"),
                r.log_loss_before
            )
        }
    });
    Ok(())
}
