//! `inza study`: the interactive review loop, and the one-card forms that
//! agents use (`--json --show-back`, then `--card ID --grade N`).

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Lines, StdinLock};
use std::time::Instant;

use inza_core::render::{Card, Field, Section, Side, TypedComparison, compare_typed};
use inza_core::sched::{self, AllAnswers, Due, DueCounts, Grade, QueueEntry, Schedule};
use inza_core::{Store, StudyFilter};
use serde::Serialize;

use crate::Ctx;
use crate::cli::{GradeArg, StudyArgs};
use crate::error::{Error, Result};
use crate::output::{Ansi, prompt, stdout_line};
use crate::paint::Paint;
use crate::text::{count, due, grade_name, now_ms, one_line, span};

pub fn run(cx: &mut Ctx, args: StudyArgs) -> Result {
    let filter = StudyFilter {
        decks: args.deck,
        tags: args.tag,
    };
    let mut s = cx.store()?;
    // An unknown deck is an error, as in `card list --deck`, not an
    // empty queue.
    for d in &filter.decks {
        s.deck(d)?;
    }
    if let Some(g) = args.grade {
        let g = match g {
            GradeArg::Again => Grade::Again,
            GradeArg::Hard => Grade::Hard,
            GradeArg::Good => Grade::Good,
            GradeArg::Easy => Grade::Easy,
        };
        return answer_one(cx, &mut s, &filter, args.card, g);
    }
    if cx.out.json || args.card.is_some() || !std::io::stdin().is_terminal() {
        return show_one(cx, &mut s, &filter, args.card, args.show_back);
    }
    Session {
        s: &mut s,
        filter: &filter,
        a: cx.out.ansi,
        lines: std::io::stdin().lock().lines(),
        studied: 0,
        undoable: Vec::new(),
        mark: 0,
    }
    .run()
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
            t.push_str(&a.yellow(leech_note(r.suspended)));
        }
        t
    });
    Ok(())
}

fn leech_note(suspended: bool) -> &'static str {
    if suspended {
        " The card is a leech and is suspended."
    } else {
        " The card is a leech (tagged `leech`)."
    }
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
    // The JSON text is plain; the hint is open, since an agent cannot ask.
    let plain = Paint::open(Ansi::default());
    let one = OneCard {
        card_id: id.clone(),
        note_key: front.note_key.clone(),
        deck_id: front.deck_id.clone(),
        counts,
        front: plain.card(&front.card),
        back: back.as_ref().map(|b| plain.card(&b.card)),
    };
    cx.out.emit(&one, |a| {
        let p = Paint::open(a);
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

// ---- the interactive session ----

/// The next card and the counts, as an answer returns them: one queue
/// build per card, not three (it reads every card of the store).
type Upcoming = (Option<QueueEntry>, DueCounts);

/// Why a card ends without an answer.
enum Stop {
    /// `q`, or the end of input (Ctrl-D).
    Quit,
    /// A bury, suspend, or undo changed the queue: show the next card.
    NextCard,
    Failed(Error),
}

impl From<Error> for Stop {
    fn from(e: Error) -> Stop {
        Stop::Failed(e)
    }
}

impl From<inza_core::Error> for Stop {
    fn from(e: inza_core::Error) -> Stop {
        Stop::Failed(e.into())
    }
}

/// A change of this session that `u` may undo.
enum Change {
    Answer,
    BuryOrSuspend,
}

struct Session<'a> {
    s: &'a mut Store,
    filter: &'a StudyFilter,
    a: Ansi,
    lines: Lines<StdinLock<'static>>,
    studied: usize,
    /// The changes of this session, newest last. Older changes on the
    /// device (edits, imports) are never undone from here.
    undoable: Vec<Change>,
    /// The device's next event number after this session's last change.
    /// Undo takes back the newest change of the store, so when another
    /// command changed the profile since, `u` would undo that one.
    mark: u64,
}

impl Session<'_> {
    fn run(mut self) -> Result {
        let mut upcoming: Option<Upcoming> = None;
        loop {
            let (entry, counts) = match upcoming.take() {
                Some(u) => u,
                None => {
                    let q = self.s.queue(self.filter)?;
                    let now = self.s.device_mut().env_mut().now_ms();
                    (sched::next_card(&q, now), q.counts)
                }
            };
            let Some(entry) = entry else {
                stdout_line(format!(
                    "\nNothing more is due. {} studied.",
                    count(self.studied, "card")
                ));
                return Ok(());
            };
            match self.card(&entry.card_id, counts) {
                Ok(u) => upcoming = Some(u),
                Err(Stop::NextCard) => {}
                Err(Stop::Quit) => {
                    stdout_line(format!("\n{} studied.", count(self.studied, "card")));
                    return Ok(());
                }
                Err(Stop::Failed(e)) => return Err(e),
            }
        }
    }

    /// One card: the front, the reveal, the grade.
    fn card(&mut self, id: &str, counts: DueCounts) -> Result<Upcoming, Stop> {
        let a = self.a;
        let front = self.s.show_card(id, Side::Front)?;
        let started = Instant::now();
        stdout_line(format!(
            "\n{}  {}",
            counts_line(counts, a),
            a.dim(&one_line(&front.deck_title))
        ));
        let closed_hint = Paint {
            ansi: a,
            ..Paint::default()
        };
        stdout_line(format!("\n{}\n", closed_hint.card(&front.card)));
        let typed = self.reveal(id, &front.card)?;

        let back = self.s.show_card(id, Side::Back)?;
        let compared: BTreeMap<u32, TypedComparison> = back
            .card
            .typed
            .iter()
            .filter_map(|t| {
                let expected = t.expected.as_deref()?;
                let given = typed.get(&t.slot).map_or("", String::as_str);
                Some((t.slot, compare_typed(given, expected)))
            })
            .collect();
        let p = Paint {
            typed: (!typed.is_empty()).then_some(&compared),
            ..Paint::open(a)
        };
        stdout_line(format!("\n{}\n", p.card(&back.card)));

        let today = self.s.today()?.today;
        let prompt = grade_line(&self.s.preview_answers(id)?, today, a);
        let g = self.grade(id, &prompt)?;
        let ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let r = self.s.answer(id, g, ms, self.filter)?;
        self.studied += 1;
        self.changed(Change::Answer)?;
        let mut t = format!(
            "{} · due {}",
            grade_name(g),
            due(&r.schedule.due, today, now_ms())
        );
        if r.leeched {
            t.push_str(leech_note(r.suspended));
        }
        stdout_line(a.dim(&t));
        Ok((r.next, r.counts))
    }

    /// Waits for the reveal: Enter, or the typed answers slot by slot.
    /// Returns the typed answers.
    fn reveal(&mut self, id: &str, card: &Card) -> Result<BTreeMap<u32, String>, Stop> {
        let has_hint = card.front.iter().any(|sec| {
            matches!(
                sec,
                Section::Content {
                    field: Field::Hint,
                    collapsed: true,
                    ..
                }
            )
        });
        let mut typed = BTreeMap::new();
        if card.typed.is_empty() {
            let keys = if has_hint {
                "[Enter] show the answer · h hint · b bury · s suspend · u undo · q quit "
            } else {
                "[Enter] show the answer · b bury · s suspend · u undo · q quit "
            };
            loop {
                let l = self.ask(&self.a.dim(keys))?;
                match l.trim() {
                    "h" if has_hint => self.show_hint(card),
                    k if self.session_key(k, id)? => {}
                    _ => return Ok(typed),
                }
            }
        }
        // At a typed answer every key is text, except `q`. An empty first
        // line opens a hidden hint; after that, an empty line is an empty
        // answer.
        let mut hint_shown = !has_hint;
        for slot in &card.typed {
            let label = if card.typed.len() > 1 {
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
                let l = self.ask(&format!("Type the answer{label}{}: ", self.a.dim(extra)))?;
                if l.trim().is_empty() && !hint_shown {
                    hint_shown = true;
                    self.show_hint(card);
                    continue;
                }
                typed.insert(slot.slot, l);
                break;
            }
        }
        Ok(typed)
    }

    fn grade(&mut self, id: &str, prompt: &str) -> Result<Grade, Stop> {
        loop {
            let l = self.ask(prompt)?;
            match l.trim() {
                "1" => return Ok(Grade::Again),
                "2" => return Ok(Grade::Hard),
                "3" | "" => return Ok(Grade::Good),
                "4" => return Ok(Grade::Easy),
                k if self.session_key(k, id)? => {}
                _ => stdout_line(self.a.dim("Press 1–4, Enter for Good, u, b, s, or q.")),
            }
        }
    }

    /// `u`, `b`, or `s` on the card `id`. False for another key; true when
    /// there was nothing to undo; a change of the queue stops the card.
    fn session_key(&mut self, key: &str, id: &str) -> Result<bool, Stop> {
        let a = self.a;
        match key {
            "u" => {
                let Some(change) = self.undoable.pop() else {
                    stdout_line(a.dim("Nothing to undo in this session."));
                    return Ok(true);
                };
                if self.next_seq()? != self.mark {
                    self.undoable.clear();
                    stdout_line(a.dim(
                        "Not undone: another command changed this profile after this session's last change, and undo takes back the newest change.",
                    ));
                    return Ok(true);
                }
                let label = self.s.undo()?;
                self.mark = self.next_seq()?;
                // An undone answer brings its card back to the queue.
                if let Change::Answer = change {
                    self.studied -= 1;
                }
                stdout_line(a.dim(&format!("Undone: {label}.")));
            }
            "b" => {
                self.s.bury(&[id.to_string()])?;
                self.changed(Change::BuryOrSuspend)?;
                stdout_line(a.dim("Buried until tomorrow."));
            }
            "s" => {
                self.s.suspend(&[id.to_string()], true)?;
                self.changed(Change::BuryOrSuspend)?;
                stdout_line(a.dim("Suspended."));
            }
            _ => return Ok(false),
        }
        Err(Stop::NextCard)
    }

    /// Records a change of this session that `u` may undo.
    fn changed(&mut self, c: Change) -> Result<(), Stop> {
        self.undoable.push(c);
        self.mark = self.next_seq()?;
        Ok(())
    }

    fn next_seq(&self) -> Result<u64, Stop> {
        Ok(self
            .s
            .device()
            .state()
            .map_err(Error::from)?
            .next_device_seq)
    }

    /// Reads one line after a prompt. `q` and the end of input end the
    /// session.
    fn ask(&mut self, prompt_text: &str) -> Result<String, Stop> {
        prompt(prompt_text);
        match self.lines.next() {
            Some(Ok(l)) if l.trim() == "q" => Err(Stop::Quit),
            Some(Ok(l)) => Ok(l),
            // The end of input, or a terminal that closed.
            _ => {
                prompt("\n");
                Err(Stop::Quit)
            }
        }
    }

    fn show_hint(&self, card: &Card) {
        stdout_line(format!("\n{}\n", Paint::open(self.a).card(card)));
    }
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

/// How long until a schedule is due, as on a grade button.
fn next_in(s: &Schedule, today: i32, now: i64) -> String {
    match s.due {
        Due::At { ms } => span(ms - now),
        Due::Day { day } => span(i64::from(day - today).max(0) * 86_400_000),
        Due::New { .. } => "new".into(),
    }
}
