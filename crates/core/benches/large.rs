//! Benchmarks of the core on a large generated collection, so later changes
//! can see regressions.
//!
//! `cargo bench -p inza-core --bench large`. `INZA_BENCH_NOTES` sets the
//! collection size (default 50 000 notes, about 63 000 cards); a fifth of
//! the cards have review history, about 5% of them due today. The collection is a database file in a
//! temporary directory, opened like the apps open it (WAL).

use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Instant;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use inza_core::codec::encode_schedule;
use inza_core::deck::Files;
use inza_core::import;
use inza_core::render::Side;
use inza_core::sched::{Due, Grade, Phase, Schedule};
use inza_core::sync::event::Body;
use inza_core::sync::server::{MemServerStore, Server, ServerConfig};
use inza_core::sync::sim::{DirectTransport, TestEnv};
use inza_core::sync::types::{AccountId, Epoch, RecordId};
use inza_core::{ImportChoices, SearchQuery, Store, StudyFilter};

const DECKS: usize = 5;

fn notes() -> usize {
    std::env::var("INZA_BENCH_NOTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50_000)
}

/// A package of `n` notes in 10 files: prompt_response notes (every third
/// with a reverse card) and cloze notes with two clozes, with tags.
fn package(deck: &str, n: usize, first: usize) -> Files {
    let mut f = Files::new();
    f.insert(
        "deck.yaml".into(),
        format!("format: open-deck\nid: {deck}\ntitle: {deck}\nlanguage: en\n").into_bytes(),
    );
    let per_file = n.div_ceil(10).max(1);
    for file in 0..n.div_ceil(per_file) {
        let mut y = String::from("notes:\n");
        for i in file * per_file..((file + 1) * per_file).min(n) {
            let id = first + i;
            let tag = format!("level/{}", id % 7);
            if i % 4 == 3 {
                y.push_str(&format!(
                    "  - id: n{id}\n    type: cloze\n    tags: [{tag}, cloze]\n    text: 'Item {id} has <span data-cloze=\"c1\">part one</span> and <span data-cloze=\"c2\" title=\"hint\">part <b>two</b></span>.'\n    extra: Some extra text for note {id}.\n"
                ));
            } else {
                y.push_str(&format!(
                    "  - id: n{id}\n    type: prompt_response\n    tags: [{tag}]\n    prompt: 'What is <b>item {id}</b>?'\n    answer: 'It is the answer to item {id}, with <i>markup</i>.'\n"
                ));
                if i % 3 == 0 {
                    y.push_str(&format!("    reverse: 'The reverse of item {id}'\n"));
                }
            }
        }
        f.insert(format!("notes/{file:03}.yaml"), y.into_bytes());
    }
    f
}

struct Collection {
    store: Store,
    _dir: TempDir,
}

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(name: &str) -> TempDir {
    let d = std::env::temp_dir().join(format!("inza-bench-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    TempDir(d)
}

/// A store in a database file, opened like the apps open it, on a clock
/// that the benchmark sets.
fn open(dir: &TempDir) -> (Store, Arc<AtomicI64>) {
    let conn = rusqlite::Connection::open(dir.0.join("inza.db")).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let clock = Arc::new(AtomicI64::new(now));
    let store = Store::open(conn, TestEnv::new(clock.clone(), 7)).unwrap();
    (store, clock)
}

fn import_all(s: &mut Store, total: usize) {
    for d in 0..DECKS {
        let p =
            import::prepare(&package(&format!("bench/d{d}"), total / DECKS, d * total)).unwrap();
        s.apply_import(&p, &ImportChoices::default()).unwrap();
    }
}

/// The collection: `notes()` notes in [`DECKS`] decks; a fifth of the cards
/// have reviews, due from 5 days ago to 115 days ahead.
fn collection() -> Collection {
    let dir = temp_dir("collection");
    let (mut store, clock) = open(&dir);
    // Import and review 20 days ago, so today has no answers yet.
    let now = clock.load(Ordering::Relaxed);
    clock.store(now - 20 * 86_400_000, Ordering::Relaxed);
    let t = Instant::now();
    import_all(&mut store, notes());
    eprintln!("setup: import of {} notes in {:?}", notes(), t.elapsed());
    let then = store.today().unwrap().today;
    let today = then + 20;
    let cards: Vec<String> = store
        .search(&SearchQuery::default())
        .unwrap()
        .rows
        .into_iter()
        .map(|r| r.card_id)
        .collect();
    let mut bodies = Vec::new();
    for (i, c) in cards.iter().enumerate().filter(|(i, _)| i % 5 == 0) {
        let before = Schedule::new(i as u32);
        let mut after = Schedule::new(i as u32);
        after.phase = Phase::Review;
        after.due = Due::Day {
            day: today - 5 + (i % 121) as i32,
        };
        after.interval_days = 10;
        after.reps = 1;
        after.last_review_day = Some(then);
        bodies.push(Body::Review {
            card: RecordId::from(c.as_str()),
            grade: 3,
            duration_ms: 5_000,
            state_before: encode_schedule(&before),
            state_after: encode_schedule(&after),
        });
    }
    let t = Instant::now();
    for chunk in bodies.chunks(2_000) {
        store.device_mut().commit(chunk.to_vec(), false).unwrap();
    }
    eprintln!(
        "setup: {} cards, {} reviews in {:?}",
        cards.len(),
        bodies.len(),
        t.elapsed()
    );
    clock.store(now, Ordering::Relaxed);
    eprintln!(
        "setup: counts {:?}",
        store.queue(&StudyFilter::default()).unwrap().counts
    );
    Collection { store, _dir: dir }
}

fn study(c: &mut Criterion) {
    let mut col = collection();
    let s = &mut col.store;
    let all = StudyFilter::default();
    let one = StudyFilter {
        decks: vec!["bench/d0".into()],
        tags: vec![],
    };
    let mut g = c.benchmark_group("study");
    g.sample_size(10);
    g.bench_function("decks", |b| b.iter(|| black_box(s.decks().unwrap())));
    g.bench_function("deck_counts", |b| {
        b.iter(|| black_box(s.deck_counts().unwrap()))
    });
    g.bench_function("queue_all", |b| {
        b.iter(|| black_box(s.queue(&all).unwrap()))
    });
    g.bench_function("next_card_all", |b| {
        b.iter(|| black_box(s.next_card(&all).unwrap()))
    });
    g.bench_function("next_card_one_deck", |b| {
        b.iter(|| black_box(s.next_card(&one).unwrap()))
    });
    // A new process (the CLI): open the database and build the queue.
    let path = col._dir.0.join("inza.db");
    g.bench_function("next_card_cold", |b| {
        b.iter(|| {
            let conn = rusqlite::Connection::open(&path).unwrap();
            let mut s = Store::open(
                conn,
                Box::new(inza_core::sync::device::SystemEnv::default()),
            )
            .unwrap();
            black_box(s.next_card(&all).unwrap())
        })
    });
    // An app start: open the database and show the deck list.
    g.bench_function("deck_counts_cold", |b| {
        b.iter(|| {
            let mut s = Store::open_path(&path).unwrap();
            black_box(s.deck_counts().unwrap())
        })
    });
    let s = &mut col.store;
    let card = s.next_card(&all).unwrap().unwrap().card_id;
    g.bench_function("show_card", |b| {
        b.iter(|| black_box(s.show_card(&card, Side::Back).unwrap()))
    });
    g.bench_function("preview_answers", |b| {
        b.iter(|| black_box(s.preview_answers(&card).unwrap()))
    });
    // Answer the next card, then undo it, so every sample sees the same
    // collection.
    g.bench_function("answer_and_undo", |b| {
        b.iter(|| {
            let id = s.next_card(&all).unwrap().unwrap().card_id;
            black_box(s.answer(&id, Grade::Good, 3_000, &all).unwrap());
            s.undo().unwrap();
        })
    });
    // The clock does not move, so the queue holds a fixed number of
    // answers. Undo each answer outside the timed part so the queue never
    // runs out.
    g.bench_function("answer", |b| {
        b.iter_custom(|iters| {
            let mut total = std::time::Duration::ZERO;
            for _ in 0..iters {
                let id = s.next_card(&all).unwrap().unwrap().card_id;
                let t = Instant::now();
                black_box(s.answer(&id, Grade::Good, 3_000, &all).unwrap());
                total += t.elapsed();
                s.undo().unwrap();
            }
            total
        })
    });
    g.bench_function("search_all", |b| {
        b.iter(|| black_box(s.search(&SearchQuery::default()).unwrap().rows))
    });
    g.bench_function("stats_all", |b| {
        b.iter(|| black_box(s.stats(&all, 30).unwrap()))
    });
    g.bench_function("tags", |b| b.iter(|| black_box(s.tags().unwrap())));
    g.finish();
}

fn importing(c: &mut Criterion) {
    let n = notes();
    let mut g = c.benchmark_group("import");
    g.sample_size(10);
    let files = package("bench/one", n, 0);
    g.bench_function("prepare", |b| {
        b.iter(|| black_box(import::prepare(&files).unwrap()))
    });
    let prepared = import::prepare(&files).unwrap();
    g.bench_function("apply_new", |b| {
        b.iter_batched(
            || {
                let d = temp_dir("import");
                (open(&d).0, d)
            },
            |(mut s, d)| {
                black_box(
                    s.apply_import(&prepared, &ImportChoices::default())
                        .unwrap(),
                );
                (s, d)
            },
            BatchSize::PerIteration,
        )
    });
    g.finish();
}

/// A first push of a whole collection: one import group of `notes()`
/// notes, sent in 1 MiB batches to the in-memory server. A round that read
/// or decoded the whole outbox, or a group outcome looked up per member,
/// made it quadratic.
fn pushing(c: &mut Criterion) {
    let prepared = import::prepare(&package("bench/push", notes(), 0)).unwrap();
    let mut g = c.benchmark_group("sync");
    g.sample_size(10);
    g.bench_function("push_import", |b| {
        b.iter_batched(
            || {
                let d = temp_dir("push");
                let (mut s, _) = open(&d);
                s.apply_import(&prepared, &ImportChoices::default())
                    .unwrap();
                (s, d)
            },
            |(mut s, d)| {
                let mut server = Server::new(
                    MemServerStore::new(inza_core::schema::CARD, Epoch([1; 16])),
                    inza_core::core_hooks(),
                    ServerConfig::default(),
                );
                let mut t = DirectTransport {
                    server: &mut server,
                    account: AccountId("bench".into()),
                    now: 0,
                };
                assert!(s.sync(&mut t).unwrap().done);
                (s, d)
            },
            BatchSize::PerIteration,
        )
    });
    g.finish();
}

criterion_group!(benches, study, importing, pushing);
criterion_main!(benches);
