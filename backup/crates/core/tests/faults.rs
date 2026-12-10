//! Faults of several connections on one database file: another process
//! (the CLI, an app's sync worker) that commits in the middle of an
//! operation. A progress handler on the first connection runs the other
//! connection's operation at the k-th callback, for every k until the
//! operation ends, so the commit lands at each point of the operation and
//! no test depends on timing.

mod common;

use std::path::PathBuf;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, Mutex};

use common::*;
use inza_core::sched::{Grade, Phase};
use inza_core::sync::sim::{DirectTransport, TestEnv};
use inza_core::sync::types::AccountId;
use inza_core::{Store, StudyFilter};
use rusqlite::Connection;

/// The other connection's work and when to run it.
#[derive(Default)]
struct TrapState {
    /// Progress callbacks since the trap was set.
    calls: u32,
    /// The callback that runs `work`.
    at: u32,
    work: Option<Box<dyn FnOnce() + Send>>,
}

type Trap = Arc<Mutex<TrapState>>;

/// Two stores on one database file in WAL mode (as `Store::open_path`
/// opens it), on one test clock, with a trap on the first.
struct Pair {
    a: Store,
    b: Arc<Mutex<Store>>,
    trap: Trap,
    path: PathBuf,
}

/// Virtual machine steps between progress callbacks.
const STEPS: i32 = 10;

impl Pair {
    fn new(name: &str) -> Pair {
        let path =
            std::env::temp_dir().join(format!("inza-faults-{}-{name}.sqlite", std::process::id()));
        remove_db(&path);
        let clock = Clock(Arc::new(AtomicI64::new(T0)));
        let trap = Trap::default();
        let open = |trap: Option<Trap>, seed: u64| {
            let mut c = Connection::open(&path).unwrap();
            c.pragma_update(None, "journal_mode", "WAL").unwrap();
            // The other connection must not wait for a lock that the
            // operation under test holds: in one thread, it would wait
            // for ever. It fails at once with "database is locked".
            c.busy_timeout(std::time::Duration::ZERO).unwrap();
            if let Some(trap) = trap {
                c.progress_handler(
                    STEPS,
                    Some(move || {
                        let work = {
                            let mut t = trap.lock().unwrap();
                            t.calls += 1;
                            if t.calls == t.at { t.work.take() } else { None }
                        };
                        if let Some(w) = work {
                            w();
                        }
                        false
                    }),
                )
                .unwrap();
            }
            Store::open(c, TestEnv::new(clock.0.clone(), seed)).unwrap()
        };
        let a = open(Some(trap.clone()), 7);
        let b = Arc::new(Mutex::new(open(None, 8)));
        Pair { a, b, trap, path }
    }

    /// Runs `op` on the first store with `other` on the second at the
    /// `at`-th progress callback of `op`. Returns the result of `op`, and
    /// the result of `other` if it ran (`None`: `op` ended before).
    fn race<T>(
        &mut self,
        at: u32,
        op: impl FnOnce(&mut Store) -> inza_core::Result<T>,
        other: impl FnOnce(&mut Store) -> inza_core::Result<()> + Send + 'static,
    ) -> (inza_core::Result<T>, Option<inza_core::Result<()>>) {
        let done: Arc<Mutex<Option<inza_core::Result<()>>>> = Arc::default();
        let (b, d) = (self.b.clone(), done.clone());
        *self.trap.lock().unwrap() = TrapState {
            calls: 0,
            at,
            work: Some(Box::new(move || {
                *d.lock().unwrap() = Some(other(&mut b.lock().unwrap()));
            })),
        };
        let r = op(&mut self.a);
        self.trap.lock().unwrap().work = None;
        let other = done.lock().unwrap().take();
        (r, other)
    }

    /// Runs `race` at many points of `op`: the first 50 progress
    /// callbacks and 100 more spread over the whole operation (counted in
    /// a first run with no other operation). `op`, `other`, and `check`
    /// (run after each round) get the round number. Returns the number of
    /// rounds.
    fn race_everywhere(
        &mut self,
        op: impl Fn(&mut Store, u32) -> inza_core::Result<()>,
        other: impl Fn(&mut Store, u32) -> inza_core::Result<()> + Send + Sync + 'static,
        check: impl Fn(&mut Store, u32),
    ) -> u32 {
        let (r, _) = self.race(u32::MAX, |s| op(s, 0), |_| Ok(()));
        r.unwrap();
        let total = self.trap.lock().unwrap().calls;
        let mut points: Vec<u32> = (1..=total.min(50))
            .chain((0..100).map(|i| 1 + total * i / 100))
            .collect();
        points.sort();
        points.dedup();
        let other = Arc::new(other);
        for (round, at) in points.iter().enumerate() {
            let round = round as u32 + 1;
            let o = other.clone();
            let (r, ran) = self.race(*at, |s| op(s, round), move |s| o(s, round));
            r.unwrap_or_else(|e| panic!("the operation failed with the other at {at}: {e}"));
            assert!(
                ran.is_some(),
                "the other operation did not run at {at} of {total}"
            );
            check(&mut self.a, round);
        }
        points.len() as u32
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        remove_db(&self.path);
    }
}

fn remove_db(path: &std::path::Path) {
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
    }
}

/// `(state before, state after)` of each live review of a card, in order,
/// as the bytes the review event stores.
fn review_states(s: &Store, card: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
    let c = s.device().connection();
    let mut st = c
        .prepare(
            "SELECT state_before, state FROM l_card_events WHERE card=?1 AND live=1 AND kind=0 ORDER BY seq",
        )
        .unwrap();
    st.query_map([card.as_bytes()], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// Another process answers a card in the middle of an answer of the same
/// card. Each answer must start from the schedule that the one before it
/// wrote: the review count is the number of reviews, and each review's
/// state before is the state after of the review before it. (Eight
/// parallel `inza study --grade` runs wrote eight reviews and left `reps`
/// at 2.)
#[test]
fn an_answer_starts_from_the_schedule_another_process_wrote() {
    let mut p = Pair::new("answer");
    import(
        &mut p.a,
        &package(
            "me/d",
            "D",
            "  - {id: n1, type: prompt_response, prompt: Q, answer: A}\n",
        ),
        &Default::default(),
    );
    let card = "me/d:n1:";
    let answer = |s: &mut Store| {
        s.answer(card, Grade::Good, 1_000, &StudyFilter::default())
            .map(|_| ())
    };
    let rounds = p.race_everywhere(
        |s, _| answer(s),
        move |s, _| {
            // Busy while the answer holds the write lock: no review.
            let _ = answer(s);
            Ok(())
        },
        |_, _| {},
    );
    assert!(rounds > 3, "{rounds}");
    let states = review_states(&p.a, card);
    assert!(states.len() as u32 >= rounds, "{}", states.len());
    assert_eq!(row(&mut p.a, card).reps as usize, states.len());
    for w in states.windows(2) {
        assert_eq!(w[1].0, w[0].1, "a review started from a stale schedule");
    }
}

/// Two processes add notes to one deck at the same time (an agent that
/// runs `inza note add` in parallel). Every new card gets its own
/// position, so the new-card order is the order of the adds.
#[test]
fn notes_added_by_two_processes_get_their_own_positions() {
    let mut p = Pair::new("add");
    p.a.create_deck(Some("me/d"), "D").unwrap();
    p.race_everywhere(
        |s, at| {
            s.create_note(
                "me/d",
                basic(&format!("a{at}"), "Q", "A"),
                &Default::default(),
            )
            .map(|_| ())
        },
        |s, at| {
            let _ = s.create_note(
                "me/d",
                basic(&format!("b{at}"), "Q", "A"),
                &Default::default(),
            );
            Ok(())
        },
        |_, _| {},
    );
    let mut positions: Vec<u32> =
        p.a.search(&Default::default())
            .unwrap()
            .rows
            .into_iter()
            .filter(|r| r.phase == Phase::New)
            .map(|r| r.position)
            .collect();
    let n = positions.len();
    positions.sort();
    positions.dedup();
    assert_eq!(positions.len(), n, "two new cards share a position");
}

/// Two processes edit the same field of a note at once. Each edit starts
/// from the value the other wrote, so the later edit replaces the earlier
/// one as a plain edit. With a stale base, the later edit replaced the
/// other one in the local view without a word, and the next sync turned it
/// into a conflict between two edits on one device.
#[test]
fn edits_of_one_field_by_two_processes_do_not_conflict() {
    let mut p = Pair::new("edit");
    import(
        &mut p.a,
        &package(
            "me/d",
            "D",
            "  - {id: n1, type: prompt_response, prompt: Q, answer: one}\n",
        ),
        &Default::default(),
    );
    let edit = |s: &mut Store, answer: String| {
        let mut n = s.note("me/d:n1")?.note;
        if let inza_core::deck::NoteBody::PromptResponse(pr) = &mut n.body {
            pr.answer = vec![inza_core::deck::Part::html(answer)];
        }
        s.edit_note("me/d:n1", n, &Default::default(), &Default::default())
            .map(|_| ())
    };
    let last_other: Arc<Mutex<Option<u32>>> = Arc::default();
    let l = last_other.clone();
    p.race_everywhere(
        move |s, at| edit(s, format!("a {at}")),
        move |s, at| {
            if edit(s, format!("b {at}")).is_ok() {
                *l.lock().unwrap() = Some(at);
            }
            Ok(())
        },
        |s, at| {
            // This process's edit is the later one, or the other process
            // could not write while it held the lock.
            assert_eq!(answer_of(s, "me/d:n1"), format!("a {at}"));
        },
    );
    assert!(
        last_other.lock().unwrap().is_some(),
        "the other edit never landed"
    );
    assert!(p.a.conflicts(true).unwrap().is_empty());
    let mut server = server();
    sync(&mut p.a, &mut server, T0);
    assert!(p.a.conflicts(true).unwrap().is_empty());
}

/// An answer reads the study index in its write transaction (load
/// balancing). On a cold open, that load still counts after the commit: the
/// deck list after the first answer does not load the index again.
#[test]
fn a_first_answer_loads_the_study_index_once() {
    let mut p = Pair::new("cold");
    import(
        &mut p.a,
        &package(
            "me/d",
            "D",
            "  - {id: n1, type: prompt_response, prompt: Q, answer: A}\n",
        ),
        &Default::default(),
    );
    let mut cold = p.b.lock().unwrap();
    assert!(cold.user_settings().unwrap().settings.load_balancing);
    assert_eq!(cold.study_index_loads(), 0);
    cold.answer("me/d:n1:", Grade::Good, 1_000, &StudyFilter::default())
        .unwrap();
    cold.deck_counts().unwrap();
    assert_eq!(cold.study_index_loads(), 1);
    assert!(cold.check_study_index().unwrap().is_none());
}

/// A sync (an app's sync worker, `inza sync`) while another process
/// answers cards. The sync must not fail with "database is locked" when the
/// other process commits between its first read and its first write: it
/// waits for the lock like every other writer, and the answers it did not
/// see go in the next sync.
#[test]
fn a_sync_survives_an_answer_in_another_process() {
    let mut p = Pair::new("sync");
    let mut notes = String::new();
    for i in 0..200 {
        notes.push_str(&format!(
            "  - {{id: n{i}, type: prompt_response, prompt: Q{i}, answer: A{i}}}\n"
        ));
    }
    import(&mut p.a, &package("me/d", "D", &notes), &Default::default());
    let server = Arc::new(Mutex::new(server()));
    sync(&mut p.a, &mut server.lock().unwrap(), T0);
    let srv = server.clone();
    p.race_everywhere(
        move |s, _| {
            let mut server = srv.lock().unwrap();
            let mut t = DirectTransport {
                server: &mut server,
                account: AccountId("acct".into()),
                now: T0,
            };
            s.sync(&mut t).map(|_| ())
        },
        |s, at| {
            let card = format!("me/d:n{}:", at % 200);
            let _ = s.answer(&card, Grade::Good, 1_000, &StudyFilter::default());
            Ok(())
        },
        |_, _| {},
    );
    let mut server = server.lock().unwrap();
    sync(&mut p.a, &mut server, T0);
    assert_eq!(p.a.device().unacked().unwrap(), 0);
}

/// Two processes import the same new package at once. The second import
/// must plan against the deck that the first one wrote: one deck, each
/// note once. With the plan outside the write transaction, a commit of the
/// other import between plan and commit gave a second deck.
#[test]
fn two_imports_of_one_package_make_one_deck() {
    let mut p = Pair::new("import");
    let files = |round: u32| {
        package(
            &format!("me/d{round}"),
            "D",
            "  - {id: n1, type: prompt_response, prompt: Q, answer: A}\n  - {id: n2, type: prompt_response, prompt: Q2, answer: A2}\n",
        )
    };
    let decks = |s: &mut Store, round: u32| {
        let id = format!("me/d{round}");
        s.decks()
            .unwrap()
            .into_iter()
            .filter(|d| d.package_id.as_deref() == Some(id.as_str()))
            .collect::<Vec<_>>()
    };
    p.race_everywhere(
        move |s, round| {
            s.apply_import(&prepare(&files(round)), &Default::default())
                .map(|_| ())
        },
        move |s, round| {
            // Busy while the import holds the write lock: no import.
            let _ = s.apply_import(&prepare(&files(round)), &Default::default());
            Ok(())
        },
        move |s, round| {
            let d = decks(s, round);
            assert_eq!(d.len(), 1, "round {round}: {d:?}");
            assert_eq!(s.deck_notes(&d[0].id, false).unwrap().len(), 2);
        },
    );
}
