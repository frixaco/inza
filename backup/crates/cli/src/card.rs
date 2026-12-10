//! `inza card`: find and show cards, read their history, and change their
//! schedule.

use inza_core::render::Side;
use inza_core::sched::{DueDateSpec, Grade, RepositionSpec, Schedule};
use inza_core::{RecordStatus, SearchPage, SearchQuery, ShownCard, StateFilter};
use serde::Serialize;
use serde_json::json;

use crate::Ctx;
use crate::cli::{CardCmd, StateArg};
use crate::error::{Error, Result};
use crate::output::Ansi;
use crate::paint::Paint;
use crate::text::{
    ago, count, due, grade_name, now_ms, page_footer, phase_name, span, status_name, table,
    truncate,
};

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
                limit: cx.out.limit(limit),
            };
            list(cx, &q)?;
        }
        CardCmd::Show { card, back } => show(cx, &card, back)?,
        CardCmd::History { card } => history(cx, &card)?,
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
            cx.store()?.reposition(
                &cards,
                RepositionSpec {
                    start,
                    step,
                    randomize: shuffle,
                    seed: crate::random_u64(),
                    shift_existing: shift,
                },
            )?;
            done(cx, &cards, "Repositioned", "repositioned");
        }
    }
    Ok(())
}

/// The output of a change to cards: `{key: [cards]}`.
fn done(cx: &Ctx, cards: &[String], verb: &str, key: &str) {
    cx.out.emit(&json!({ key: cards }), |_| {
        format!("{verb} {}.", cards.join(", "))
    });
}

/// One page of the matching cards. `--json` prints the rows; the text
/// says how many more match.
fn list(cx: &mut Ctx, q: &SearchQuery) -> Result {
    let mut s = cx.store()?;
    if let Some(d) = &q.deck {
        s.deck(d)?;
    }
    let page = s.search(q)?;
    let today = s.today()?.today;
    cx.out
        .emit(&page.rows, |a| card_table(&page, q.offset, today, a));
    Ok(())
}

fn card_table(page: &SearchPage, offset: u32, today: i32, a: Ansi) -> String {
    let footer = a.dim(&page_footer(
        offset,
        page.rows.len(),
        page.total as usize,
        "card",
    ));
    if page.rows.is_empty() {
        return if page.total == 0 {
            "No cards.".into()
        } else {
            footer
        };
    }
    let now = now_ms();
    let cells: Vec<Vec<String>> = page
        .rows
        .iter()
        .map(|r| {
            let mut state = phase_name(r.phase).to_string();
            for (on, what) in [(r.suspended, "suspended"), (r.buried, "buried")] {
                if on {
                    state.push_str(&format!(", {what}"));
                }
            }
            if r.status != RecordStatus::Live {
                state.push_str(&format!(", {}", status_name(r.status)));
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
        "{}\n{footer}",
        table(&["CARD", "STATE", "DUE", "CONTENT"], &cells, a)
    )
}

fn show(cx: &mut Ctx, card: &str, back: bool) -> Result {
    let mut s = cx.store()?;
    let side = if back { Side::Back } else { Side::Front };
    let shown = s.show_card(card, side)?;
    #[derive(Serialize)]
    struct Shown<'a> {
        text: String,
        #[serde(flatten)]
        shown: &'a ShownCard,
    }
    // The hint is open: there is nobody to ask for it.
    cx.out.emit(
        &Shown {
            text: Paint::open(Ansi::default()).card(&shown.card),
            shown: &shown,
        },
        |a| {
            format!(
                "{}\n\n{}",
                a.dim(&shown.card_id),
                Paint::open(a).card(&shown.card)
            )
        },
    );
    Ok(())
}

fn history(cx: &mut Ctx, card: &str) -> Result {
    let mut s = cx.store()?;
    let rows = s.card_history(card)?;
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
    Ok(())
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
