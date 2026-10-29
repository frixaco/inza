//! `inza study`: the interactive review loop, and the one-card forms that
//! agents use (`--json --show-back`, then `--card ID --grade N`).

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::time::Instant;

use inza_core::render::{Field, Section, Side, TypedComparison, compare_typed};
use inza_core::sched::{self, AllAnswers, DueCounts, Grade, QueueEntry, Schedule};
use inza_core::{Store, StudyFilter};
use serde::Serialize;

use crate::Ctx;
use crate::card::grade_name;
use crate::cli::{GradeArg, StudyArgs};
use crate::error::{Error, Result};
use crate::output::{Ansi, stdout_line};
use crate::paint::Paint;
use crate::text::{due, now_ms, span};

fn grade(g: GradeArg) -> Grade {
    match g {
        GradeArg::Again => Grade::Again,
        GradeArg::Hard => Grade::Hard,
        GradeArg::Good => Grade::Good,
        GradeArg::Easy => Grade::Easy,
    }
}

/// How long until a schedule is due, as on a grade button.
fn next_in(s: &Schedule, today: i32, now: i64) -> String {
    match s.due {
        inza_core::sched::Due::At { ms } => span(ms - now),
        inza_core::sched::Due::Day { day } => span(i64::from(day - today).max(0) * 86_400_000),
        inza_core::sched::Due::New { .. } => "new".into(),
    }
}

pub fn run(cx: &mut Ctx, args: StudyArgs) -> Result {
    let filter = StudyFilter {
        decks: args.deck,
        tags: args.tag,
    };
    let mut s = cx.store()?;
    if let Some(g) = args.grade {
        return answer_one(cx, &mut s, &filter, args.card, grade(g));
    }
    if cx.out.json || args.card.is_some() || !std::io::stdin().is_terminal() {
        return show_one(cx, &mut s, &filter, args.card, args.show_back);
    }
    interactive(cx, &mut s, &filter)
}

fn answer_one(
    cx: &Ctx,
    s: &mut Store,
    filter: &StudyFilter,
    card: Option<String>,
    g: Grade,
) -> Result {
    let card = match card {
        Some(c) => c,
        None => {
            s.next_card(filter)?
                .ok_or_else(|| Error::new("nothing_due", "nothing is due"))?
                .card_id
        }
    };
    let r = s.answer(&card, g, 0, filter)?;
    let today = s.today()?.today;
    cx.out.emit(&r, |a| {
        let mut t = format!(
            "Answered {card} with {}. Due {}.",
            grade_name(g),
            due(&r.schedule.due, today, now_ms())
        );
        if r.leeched {
            t.push_str(&a.yellow(&leech_note(r.suspended)));
        }
        t
    });
    Ok(())
}

fn leech_note(suspended: bool) -> String {
    if suspended {
        " The card is a leech and is suspended.".into()
    } else {
        " The card is a leech (tagged `leech`).".into()
    }
}

#[derive(Serialize)]
struct OneCard {
    card_id: String,
    note_key: String,
    deck_id: String,
    counts: DueCounts,
    front: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    back: Option<String>,
}

fn show_one(
    cx: &Ctx,
    s: &mut Store,
    filter: &StudyFilter,
    card: Option<String>,
    show_back: bool,
) -> Result {
    let q = s.queue(filter)?;
    let counts = q.counts;
    let id = match card {
        Some(c) => c,
        None => match sched::next_card(&q, s.device_mut().env_mut().now_ms()) {
            Some(e) => e.card_id,
            None => {
                cx.out.emit(
                    &serde_json::json!({ "card": null, "counts": counts }),
                    |_| "Nothing is due.".into(),
                );
                return Ok(());
            }
        },
    };
    let front = s.show_card(&id, Side::Front)?;
    let back = if show_back {
        Some(s.show_card(&id, Side::Back)?)
    } else {
        None
    };
    // The JSON text is plain; the hint is open, since an agent cannot ask.
    let plain = Paint {
        open_hint: true,
        ..Paint::default()
    };
    let one = OneCard {
        card_id: id.clone(),
        note_key: front.note_key.clone(),
        deck_id: front.deck_id.clone(),
        counts,
        front: plain.card(&front.card),
        back: back.as_ref().map(|b| plain.card(&b.card)),
    };
    cx.out.emit(&one, |a| {
        let p = Paint {
            ansi: a,
            open_hint: true,
            typed: None,
        };
        let mut t = format!("{}\n\n{}", a.dim(&id), p.card(&front.card));
        if let Some(b) = &back {
            t.push_str(&format!(
                "\n\n{}\n{}",
                a.dim("─── back ───"),
                p.card(&b.card)
            ));
        }
        t.push_str(&a.dim(&format!(
            "\n\nGrade it: inza study --card '{id}' --grade again|hard|good|easy"
        )));
        t
    });
    Ok(())
}

/// Reads one line from the terminal after a prompt; `None` at the end of
/// input (Ctrl-D).
fn ask(lines: &mut impl Iterator<Item = std::io::Result<String>>, prompt: &str) -> Option<String> {
    print!("{prompt}");
    std::io::stdout().flush().ok();
    match lines.next() {
        Some(Ok(l)) => Some(l),
        _ => {
            println!();
            None
        }
    }
}

fn interactive(cx: &Ctx, s: &mut Store, filter: &StudyFilter) -> Result {
    let a = cx.out.ansi;
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut studied = 0;
    // The changes of this session that `u` may undo, newest last: true for
    // an answer, false for a bury or suspend. Older changes on the device
    // (edits, imports) are never undone from here.
    let mut session: Vec<bool> = Vec::new();
    let bye = |n: usize| stdout_line(format!("\n{} studied.", crate::text::count(n, "card")));
    // The next card and the counts, when the last answer gave them: one
    // queue build per card, not three (it reads every card of the store).
    let mut next: Option<(Option<QueueEntry>, DueCounts)> = None;
    'cards: loop {
        let (entry, counts) = match next.take() {
            Some(n) => n,
            None => {
                let q = s.queue(filter)?;
                (
                    sched::next_card(&q, s.device_mut().env_mut().now_ms()),
                    q.counts,
                )
            }
        };
        let Some(entry) = entry else {
            stdout_line(format!(
                "\nNothing more is due. {} studied.",
                crate::text::count(studied, "card")
            ));
            return Ok(());
        };
        let id = entry.card_id;
        let front = s.show_card(&id, Side::Front)?;
        let started = Instant::now();
        let has_hint = front.card.front.iter().any(|sec| {
            matches!(
                sec,
                Section::Content {
                    field: Field::Hint,
                    collapsed: true,
                    ..
                }
            )
        });
        stdout_line(format!(
            "\n{}  {}",
            counts_line(counts, a),
            a.dim(&crate::text::one_line(&front.deck_title))
        ));
        stdout_line(format!(
            "\n{}\n",
            Paint {
                ansi: a,
                ..Paint::default()
            }
            .card(&front.card)
        ));

        // Typed answers, slot by slot; else Enter to reveal.
        let mut typed: BTreeMap<u32, String> = BTreeMap::new();
        if front.card.typed.is_empty() {
            let keys = if has_hint {
                "[Enter] show the answer · h hint · b bury · s suspend · u undo · q quit "
            } else {
                "[Enter] show the answer · b bury · s suspend · u undo · q quit "
            };
            loop {
                let Some(l) = ask(&mut lines, &a.dim(keys)) else {
                    bye(studied);
                    return Ok(());
                };
                match l.trim() {
                    "q" => {
                        bye(studied);
                        return Ok(());
                    }
                    "h" if has_hint => {
                        let open = Paint {
                            ansi: a,
                            open_hint: true,
                            typed: None,
                        };
                        stdout_line(format!("\n{}\n", open.card(&front.card)));
                    }
                    k => match session_key(k, s, &id, &mut session, &mut studied, a)? {
                        Some(true) => continue 'cards,
                        Some(false) => {}
                        None => break,
                    },
                }
            }
        } else {
            // An empty first line opens a hidden hint; after that, an empty
            // line is an empty answer.
            let several = front.card.typed.len() > 1;
            let mut hint_shown = !has_hint;
            for slot in &front.card.typed {
                let label = if several {
                    format!(" {}", slot.slot + 1)
                } else {
                    String::new()
                };
                loop {
                    let extra = if hint_shown {
                        ""
                    } else {
                        " (Enter alone: hint)"
                    };
                    let prompt = format!("Type the answer{label}{}: ", a.dim(extra));
                    let Some(l) = ask(&mut lines, &prompt) else {
                        bye(studied);
                        return Ok(());
                    };
                    if l.trim() == "q" {
                        bye(studied);
                        return Ok(());
                    }
                    if l.trim().is_empty() && !hint_shown {
                        hint_shown = true;
                        let open = Paint {
                            ansi: a,
                            open_hint: true,
                            typed: None,
                        };
                        stdout_line(format!("\n{}\n", open.card(&front.card)));
                        continue;
                    }
                    typed.insert(slot.slot, l);
                    break;
                }
            }
        }

        let back = s.show_card(&id, Side::Back)?;
        let compared: BTreeMap<u32, TypedComparison> = back
            .card
            .typed
            .iter()
            .filter_map(|t| {
                let exp = t.expected.as_deref()?;
                Some((
                    t.slot,
                    compare_typed(typed.get(&t.slot).map_or("", String::as_str), exp),
                ))
            })
            .collect();
        let p = Paint {
            ansi: a,
            open_hint: true,
            typed: (!typed.is_empty()).then_some(&compared),
        };
        stdout_line(format!("\n{}\n", p.card(&back.card)));

        let today = s.today()?.today;
        let previews = s.preview_answers(&id)?;
        let line = grade_line(&previews, today, a);
        let g = loop {
            let Some(l) = ask(&mut lines, &line) else {
                bye(studied);
                return Ok(());
            };
            match l.trim() {
                "1" => break Grade::Again,
                "2" => break Grade::Hard,
                "3" | "" => break Grade::Good,
                "4" => break Grade::Easy,
                "q" => {
                    bye(studied);
                    return Ok(());
                }
                k => match session_key(k, s, &id, &mut session, &mut studied, a)? {
                    Some(true) => continue 'cards,
                    Some(false) => {}
                    None => stdout_line(a.dim("Press 1–4, Enter for Good, u, b, s, or q.")),
                },
            }
        };
        let ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let r = s.answer(&id, g, ms, filter)?;
        studied += 1;
        session.push(true);
        next = Some((r.next.clone(), r.counts));
        let mut t = format!(
            "{} · due {}",
            grade_name(g),
            due(&r.schedule.due, today, now_ms())
        );
        if r.leeched {
            t.push_str(&leech_note(r.suspended));
        }
        stdout_line(a.dim(&t));
    }
}

/// `u`, `b`, or `s` on the card `id`: `None` for another key; else
/// whether the queue changed (`false` when there was nothing to undo).
fn session_key(
    key: &str,
    s: &mut Store,
    id: &str,
    session: &mut Vec<bool>,
    studied: &mut usize,
    a: Ansi,
) -> Result<Option<bool>> {
    match key {
        "u" => {
            // An undone answer brings its card back to the queue.
            let Some(was_answer) = session.pop() else {
                stdout_line(a.dim("Nothing to undo in this session."));
                return Ok(Some(false));
            };
            let label = s.undo()?;
            if was_answer {
                *studied -= 1;
            }
            stdout_line(a.dim(&format!("Undone: {label}.")));
        }
        "b" => {
            s.bury(&[id.to_string()])?;
            session.push(false);
            stdout_line(a.dim("Buried until tomorrow."));
        }
        "s" => {
            s.suspend(&[id.to_string()], true)?;
            session.push(false);
            stdout_line(a.dim("Suspended."));
        }
        _ => return Ok(None),
    }
    Ok(Some(true))
}

fn counts_line(c: DueCounts, a: Ansi) -> String {
    format!(
        "{} new · {} learning · {} review",
        a.sgr("34", &c.new.to_string()),
        a.sgr("31", &c.learning.to_string()),
        a.sgr("32", &c.review.to_string())
    )
}

/// `1 Again 1m  2 Hard 6m  3 Good 10m  4 Easy 3d · u undo · b bury · s suspend · q quit: `
fn grade_line(p: &AllAnswers, today: i32, a: Ansi) -> String {
    let now = now_ms();
    let g = |n: &str, name: &str, s: &Schedule| {
        format!("{} {name} {}", a.bold(n), a.dim(&next_in(s, today, now)))
    };
    format!(
        "{}  {}  {}  {}  {} ",
        g("1", "Again", &p.again.schedule),
        g("2", "Hard", &p.hard.schedule),
        g("3", "Good", &p.good.schedule),
        g("4", "Easy", &p.easy.schedule),
        a.dim("· u undo · b bury · s suspend · q quit:")
    )
}
