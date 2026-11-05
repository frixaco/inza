//! Study: reveal, grade, undo, bury, suspend, typed answers, and editing
//! the card on screen.

use gpui_kit::TestAppContext;
use inza_core::StateFilter;
use inza_core::sched::{DueDateSpec, LeechAction, Phase};

use super::{Pkg, keys_deck, open, open_with, plain_deck};
use crate::account::Account;
use crate::app::{Route, Screen};
use crate::state::StateEvent;

#[gpui_kit::test]
fn study_keys_reveal_grade_and_undo(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Study(None));
    let (first, revealed, _) = h.card();
    assert!(first.is_some() && !revealed);

    h.keys("space");
    assert_eq!(h.card(), (first.clone(), true, [0; 4]));

    // Good moves to the next card.
    h.keys("3");
    let (second, revealed, tally) = h.card();
    assert_ne!(second, first);
    assert!(!revealed);
    assert_eq!(tally, [0, 0, 1, 0]);

    // The next card asks for a typed answer, so Z is text until Esc
    // leaves the field. Undo brings the answered card back, unanswered.
    h.keys("escape z");
    assert_eq!(h.card(), (first.clone(), false, [0; 4]));
    let reps = h.store(|s| s.search(&Default::default()).unwrap().rows);
    assert!(reps.iter().all(|r| r.reps == 0), "the review was undone");
}

/// The back is read ahead off the main thread. Keys typed before it
/// arrives still count, in order: Space Space reveals and answers Good.
#[gpui_kit::test]
fn keys_typed_before_the_back_arrives_still_count(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/fast", "Fast", "f", 3)]);
    h.go(Route::Study(None));
    // The second card's back is not read yet when its keys come.
    h.keys("space 1 space space");
    let (card, revealed, tally) = h.card();
    assert_eq!(tally, [1, 0, 1, 0]);
    assert_eq!(card.as_deref(), Some("test/fast:f-002:"));
    assert!(!revealed);
}

#[gpui_kit::test]
fn keys_typed_in_the_answer_field_stay_there(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Study(None));
    h.keys("space 3");
    // The typed-answer card has the focus in its field: digits and Space
    // are text, not grades.
    h.keys("d e r space 3");
    let (_, revealed, tally) = h.card();
    assert!(!revealed);
    assert_eq!(tally, [0, 0, 1, 0]);
    let study = h.study();
    assert_eq!(study.read_with(h.cx, |s, cx| s.typed_text(cx)), "der 3");
    // ↵ in the field shows the answer.
    h.keys("enter");
    assert!(h.card().1);
}

/// Keys 1–4 record Again, Hard, Good, Easy: the core schedules each card
/// by the grade the key stands for.
#[gpui_kit::test]
fn each_grade_key_answers_with_its_grade(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/grades", "Grades", "g", 4)]);
    h.go(Route::Study(None));
    let mut graded = Vec::new();
    for key in ["1", "4", "2", "3"] {
        let (card, _, _) = h.card();
        h.keys(&format!("space {key}"));
        graded.push((key, card.unwrap()));
    }
    assert_eq!(h.card().2, [1, 1, 1, 1]);
    let rows = h.store(|s| s.search(&Default::default()).unwrap().rows);
    let row = |key: &str| {
        let id = &graded.iter().find(|(k, _)| *k == key).unwrap().1;
        rows.iter().find(|r| &r.card_id == id).unwrap()
    };
    // Again and Hard keep a new card in its learning steps; Easy graduates
    // it at once, with an interval of days.
    assert_eq!(row("1").phase, Phase::Learning);
    assert_eq!(row("2").phase, Phase::Learning);
    assert_eq!(row("4").phase, Phase::Review);
    assert!(row("4").interval_days >= 1);
    assert!(rows.iter().all(|r| r.reps == 1));
}

/// Bury and Suspend are palette commands. Each takes the card away; undo
/// brings the same card back to the screen and to the queue.
#[gpui_kit::test]
fn bury_and_suspend_from_the_palette_come_back_with_undo(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/aside", "Aside", "a", 3)]);
    h.go(Route::Study(None));
    let (first, _, _) = h.card();

    h.keys("secondary-k");
    h.type_text("bury");
    h.keys("enter");
    assert_eq!(h.count(StateFilter::Buried), 1);
    let (shown, _, _) = h.card();
    assert_ne!(shown, first);
    assert_eq!(study_counts(&mut h), 2);

    h.keys("z");
    assert_eq!(h.count(StateFilter::Buried), 0);
    assert_eq!(h.card(), (first.clone(), false, [0; 4]));
    assert_eq!(study_counts(&mut h), 3);
    let study = h.study();
    let info = study.read_with(h.cx, |s, _| s.info().map(str::to_string));
    assert_eq!(info.as_deref(), Some("Undone: Bury."));

    h.keys("secondary-k");
    h.type_text("suspend");
    h.keys("enter");
    assert_eq!(h.suspended(), 1);
    assert_ne!(h.card().0, first);

    h.keys("secondary-z");
    assert_eq!(h.suspended(), 0);
    assert_eq!(h.card().0, first);
}

fn study_counts(h: &mut super::Harness) -> u32 {
    let study = h.study();
    study.read_with(h.cx, |s, _| crate::state::due(&s.counts()))
}

/// The reveal compares what was typed with the expected answer.
#[gpui_kit::test]
fn a_typed_answer_is_compared_on_the_reveal(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Study(None));
    h.keys("space 3");
    h.type_text("der Tsch");
    h.keys("enter");
    let study = h.study();
    let results = study.read_with(h.cx, |s, _| s.typed_results());
    assert_eq!(results, vec![("der Tsch".to_string(), false)]);

    // Answer it, undo, and type it right this time.
    h.keys("1");
    h.click("button undo");
    assert_eq!(h.card().2, [0, 0, 1, 0]);
    assert!(!h.card().1);
    h.type_text("  der Tisch ");
    h.keys("enter");
    // Leading and trailing spaces do not count (DECK §8).
    let results = study.read_with(h.cx, |s, _| s.typed_results());
    assert_eq!(results.len(), 1);
    assert!(results[0].1, "{results:?}");
}

/// A typed cloze asks for the hidden text in a field (DECK §8): the field
/// has the focus, so typing fills it, and the reveal compares it.
#[gpui_kit::test]
fn a_typed_cloze_takes_the_answer_in_its_field(cx: &mut TestAppContext) {
    let deck = Pkg {
        id: "test/cloze",
        title: "Cloze",
        notes: "notes:\n  - id: rust-move\n    type: cloze\n    typed: true\n    \
                text: Assigning a value <span data-cloze=\"c1\" title=\"verb\">moves</span> it.\n"
            .into(),
        ..Pkg::default()
    };
    let mut h = open_with(cx, &[deck]);
    h.go(Route::Study(None));
    // Digits and Space are text in the field, not grades.
    h.type_text("moves");
    h.keys("space 3 enter");
    let study = h.study();
    assert!(h.card().1, "↵ in the field shows the answer");
    let results = study.read_with(h.cx, |s, _| s.typed_results());
    assert_eq!(results, vec![("moves 3".to_string(), false)]);

    h.keys("1");
    h.click("button undo");
    assert_eq!(h.card().2, [0; 4]);
    h.type_text("moves");
    h.keys("enter");
    let results = study.read_with(h.cx, |s, _| s.typed_results());
    assert_eq!(results, vec![("moves".to_string(), true)]);
}

/// A typed cloze whose card hides three pieces has a field for each. Tab
/// and Shift-Tab move between them in text order, round from the last to
/// the first; ↵ compares each with its own text.
#[gpui_kit::test]
fn tab_moves_between_the_fields_of_a_typed_cloze(cx: &mut TestAppContext) {
    let deck = Pkg {
        id: "test/slots",
        title: "Slots",
        notes: "notes:\n  - id: three\n    type: cloze\n    typed: true\n    \
                text: <span data-cloze=\"c1\">a1</span>, <span data-cloze=\"c1\">b</span> and <span data-cloze=\"c1\">c3</span>\n"
            .into(),
        ..Pkg::default()
    };
    let mut h = open_with(cx, &[deck]);
    h.go(Route::Study(None));
    h.type_text("a");
    h.keys("tab");
    h.type_text("b");
    h.keys("tab");
    h.type_text("c");
    h.keys("tab");
    h.type_text("1");
    h.keys("shift-tab");
    h.type_text("3");
    h.keys("enter");
    let study = h.study();
    let results = study.read_with(h.cx, |s, _| s.typed_results());
    assert_eq!(
        results,
        vec![
            ("a1".to_string(), true),
            ("b".to_string(), true),
            ("c3".to_string(), true)
        ]
    );
}

/// E opens the editor of the card on screen. After a save and Esc, the
/// same session shows the card with the new text; undo takes the edit
/// back.
#[gpui_kit::test]
fn an_edit_from_study_shows_on_the_card_and_undo_reverts_it(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[keys_deck()]);
    h.go(Route::Study(None));
    h.keys("space 3");
    let (card, _, _) = h.card();
    // The typed field has the focus: E is text there.
    h.keys("escape e");
    assert_eq!(h.showing(), Screen::Edit);
    let edit = h.page::<crate::screens::edit::EditView>();
    let prompt = edit.read_with(h.cx, |e, _| e.part_input(0));
    h.focus(&prompt);
    h.keys("secondary-a");
    h.type_text("a table");
    h.keys("secondary-enter escape escape");
    assert_eq!(h.showing(), Screen::Study);
    assert_eq!(h.card(), (card.clone(), false, [0, 0, 1, 0]));
    assert_eq!(h.prompt("test/keys:tisch"), "a table");
    let study = h.study();
    assert!(study.read_with(h.cx, |s, _| s.front_json().contains("a table")));

    h.keys("escape z");
    assert_eq!(h.prompt("test/keys:tisch"), "table");
    assert_eq!(h.card(), (card, false, [0, 0, 1, 0]), "the answer stays");
    assert!(!study.read_with(h.cx, |s, _| s.front_json().contains("a table")));
}

/// Another program holds the database (SQLite's lock), or the disk is
/// full: the answer fails, the card stays on screen with a notice instead
/// of the session ending, and the same grade works once the lock or the
/// space is back.
#[gpui_kit::test]
fn a_locked_store_or_a_full_disk_keeps_the_card_and_answers_again(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/many", "Many", "many", 200)]);
    h.store(|s| {
        // Wait a little for the lock, not the app's 5 s.
        s.device()
            .connection()
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        // All 200 new cards today: the full disk below needs answers
        // until the file must grow (with 20 a day, the session ended
        // after 39 answers, which sometimes fit in the file's free room).
        let mut p = s.deck_preset("test/many").unwrap();
        p.preset.new_per_day = 9999;
        s.set_preset(&p).unwrap();
    });
    h.go(Route::Study(None));
    h.keys("space");
    let (card, _, _) = h.card();
    let other = Account::open(h.dir.0.join("account"))
        .unwrap()
        .open_store()
        .unwrap();
    other
        .device()
        .connection()
        .execute_batch("BEGIN EXCLUSIVE")
        .unwrap();
    h.keys("3");
    let study = h.study();
    let notice = study.read_with(h.cx, |s, _| s.notice().map(str::to_string));
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.starts_with("Another program holds the Inza database")),
        "{notice:?}"
    );
    assert_eq!(h.card(), (card.clone(), true, [0; 4]), "the card stays");
    assert!(h.drawn("study-notice"));
    other.device().connection().execute_batch("COMMIT").unwrap();
    h.keys("3");
    assert_eq!(h.card().2, [0, 0, 1, 0]);
    assert!(!h.drawn("study-notice"));

    // A full disk: SQLite may not grow the file by a page.
    h.store(|s| {
        let c = s.device().connection();
        let pages: i64 = c.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        c.pragma_update(None, "max_page_count", pages).unwrap();
    });
    // About 13 answers fill a page; 200 cards give about 400 answers.
    let mut answers = 0;
    while h.card().0.is_some() {
        if !h.card().1 {
            h.keys("space");
        }
        h.keys("3");
        if study.read_with(h.cx, |s, _| s.notice().is_some()) {
            break;
        }
        answers += 1;
    }
    assert!(
        study.read_with(h.cx, |s, _| s.notice().is_some()),
        "no write failed in {answers} answers"
    );
    let (stuck, revealed, _) = h.card();
    assert!(revealed && stuck.is_some(), "the card stays");
    h.store(|s| {
        s.device()
            .connection()
            .pragma_update(None, "max_page_count", 1 << 30)
            .unwrap()
    });
    let before = h.card().2;
    h.keys("3");
    assert_eq!(h.card().2[2], before[2] + 1, "answers again");
    assert!(!h.drawn("study-notice"));
}

/// An image decodes off the main thread, then shows on the card on
/// screen, front and back.
#[gpui_kit::test]
fn an_image_shows_once_it_is_decoded(cx: &mut TestAppContext) {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(40, 30)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let deck = Pkg {
        id: "test/pic",
        title: "Pic",
        notes: "notes:\n  - id: pic\n    type: prompt_response\n    prompt:\n      \
                - html: What is this?\n        media:\n          - kind: image\n            \
                src: assets/images/pic.png\n            alt: A picture\n    answer: A picture\n"
            .into(),
        assets: vec![("assets/images/pic.png", png.into_inner())],
    };
    let mut h = open_with(cx, &[deck]);
    h.go(Route::Study(None));
    let study = h.study();
    h.run();
    assert_eq!(study.read_with(h.cx, |s, _| s.images_shown()), 1);
    h.keys("space");
    assert_eq!(study.read_with(h.cx, |s, _| s.images_shown()), 1);
}

/// An image this device lacks shows once the sync worker fetches it, on
/// the side on screen.
#[gpui_kit::test]
fn a_fetched_image_shows_on_the_card_on_screen(cx: &mut TestAppContext) {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(40, 30)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let deck = Pkg {
        id: "test/pic",
        title: "Pic",
        notes: "notes:\n  - id: pic\n    type: prompt_response\n    prompt: What is this?\n    \
                answer:\n      - html: A picture\n        media:\n          - kind: image\n            \
                src: assets/images/pic.png\n            alt: A picture\n"
            .into(),
        assets: vec![("assets/images/pic.png", png.clone())],
    };
    let mut h = open_with(cx, &[deck]);
    h.store(|s| {
        s.device()
            .connection()
            .execute("DELETE FROM core_media", [])
            .unwrap()
    });
    h.go(Route::Study(None));
    let study = h.study();
    h.keys("space");
    h.run();
    assert_eq!(study.read_with(h.cx, |s, _| s.images_shown()), 0);

    h.store(|s| s.put_media(&png).unwrap());
    h.state
        .update(h.cx, |_, cx| cx.emit(StateEvent::MediaFetched));
    h.run();
    assert_eq!(study.read_with(h.cx, |s, _| s.images_shown()), 1);
}

/// Sixty nested quotes are valid (the validator allows 64 levels) and used
/// to overflow the stack while GPUI laid the answer out.
#[gpui_kit::test]
fn a_deeply_nested_answer_renders_without_overflowing_the_stack(cx: &mut TestAppContext) {
    let quotes = format!(
        "{}deep{}",
        "<blockquote>".repeat(60),
        "</blockquote>".repeat(60)
    );
    let lists = format!("{}deep{}", "<ul><li>".repeat(30), "</li></ul>".repeat(30));
    let notes = format!(
        "notes:\n  - id: quotes\n    type: prompt_response\n    prompt: Quotes\n    answer: '{quotes}'\n  - id: lists\n    type: prompt_response\n    prompt: Lists\n    answer: '{lists}'\n"
    );
    let mut h = open_with(
        cx,
        &[Pkg {
            id: "stress/deep",
            title: "Deep",
            notes,
            ..Pkg::default()
        }],
    );
    h.go(Route::Study(None));
    let mut seen = Vec::new();
    for _ in 0..2 {
        h.keys("space");
        h.run();
        let (id, revealed, _) = h.card();
        assert!(revealed);
        seen.push(id.expect("a card"));
        h.keys("3");
        h.run();
    }
    seen.sort();
    assert_eq!(seen, ["stress/deep:lists:", "stress/deep:quotes:"]);
}

/// Display math wider than the card (a big matrix) starts at the card's
/// edge and scrolls sideways inside it, instead of widening the card past
/// the window.
#[gpui_kit::test]
fn wide_math_scrolls_inside_the_card(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent, point, px, size};
    let rows: String = (0..30)
        .map(|r| {
            let cells: String = (0..30)
                .map(|c| format!("<mtd><mn>{}</mn></mtd>", r * 30 + c))
                .collect();
            format!("<mtr>{cells}</mtr>")
        })
        .collect();
    let notes = format!(
        "notes:\n  - id: matrix\n    type: prompt_response\n    prompt: Matrix\n    answer: '<p>Before.</p><math display=\"block\"><mtable>{rows}</mtable></math>'\n"
    );
    let mut h = open_with(
        cx,
        &[Pkg {
            id: "stress/math",
            title: "Math",
            notes,
            ..Pkg::default()
        }],
    );
    // The narrowest window, tall enough to show the matrix above the dock.
    h.cx.simulate_resize(size(px(720.0), px(1600.0)));
    h.go(Route::Study(None));
    h.keys("space");
    let math = h.cx.debug_bounds("math").expect("the matrix");
    let content = h.cx.debug_bounds("math-content").unwrap();
    assert!(math.right() <= px(720.0), "{math:?} wider than the window");
    assert_eq!(content.left(), math.left());
    assert!(content.right() > math.right() + px(100.0));
    h.cx.simulate_event(ScrollEvent {
        position: math.center(),
        delta: ScrollDelta::Pixels(point(px(-5000.0), px(0.0))),
        ..Default::default()
    });
    h.run();
    let content = h.cx.debug_bounds("math-content").unwrap();
    assert!(
        (content.right() - math.right()).abs() < px(1.0),
        "scrolled to the end: {content:?} in {math:?}"
    );
}

/// Opening the store while another connection writes to it (the sync
/// worker creating it, the CLI with --data-dir) waits for the lock instead
/// of failing: opening writes the schema and sets WAL.
#[test]
fn the_store_opens_while_another_connection_holds_the_write_lock() {
    let dir = super::TempDir::new();
    let acct = Account::open(dir.0.join("account")).unwrap();
    std::fs::create_dir_all(acct.store_path().parent().unwrap()).unwrap();
    let other = rusqlite::Connection::open(acct.store_path()).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        other.execute_batch("COMMIT").unwrap();
    });
    let store = acct.open_store();
    release.join().unwrap();
    assert!(store.is_ok(), "{:?}", store.err());
}

/// Another program (a second Inza window, the CLI on this data directory)
/// changes the account after the learner's answer. The core's undo takes
/// back the newest change of the database, so Z took back that program's
/// change and kept the answer. Now Z changes nothing and says why; the
/// learner's next change can be undone again.
#[gpui_kit::test]
fn undo_never_takes_back_another_programs_change(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/u", "U", "u", 3)]);
    h.go(Route::Study(None));
    h.keys("space 3");
    let (on_screen, _, tally) = h.card();
    assert_eq!(tally, [0, 0, 1, 0]);
    let mut other = Account::open(h.dir.0.join("account"))
        .unwrap()
        .open_store()
        .unwrap();
    let not_shown: Vec<String> = ["test/u:u-000:", "test/u:u-001:", "test/u:u-002:"]
        .into_iter()
        .filter(|c| Some(*c) != on_screen.as_deref())
        .map(str::to_string)
        .collect();
    other.suspend(&not_shown[..1], true).unwrap();
    h.keys("z");
    let study = h.study();
    let notice = study.read_with(h.cx, |s, _| s.notice().map(str::to_string));
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.starts_with("Not undone")),
        "{notice:?}"
    );
    assert_eq!(h.suspended(), 1, "the other program's change stays");
    assert_eq!(h.card(), (on_screen.clone(), false, [0, 0, 1, 0]));

    // The learner's own next answer can be undone.
    h.keys("space 3");
    assert_eq!(h.card().2, [0, 0, 2, 0]);
    h.keys("z");
    assert_eq!(h.card(), (on_screen.clone(), false, [0, 0, 1, 0]));
    assert_eq!(h.suspended(), 1);

    // The other program's change sits between the learner's two answers.
    // Z again takes back neither it nor the first answer: both are older
    // than a change of another program.
    h.keys("z");
    assert_eq!(h.suspended(), 1, "the other program's change stays");
    assert_eq!(h.card(), (on_screen, false, [0, 0, 1, 0]));
    let reps: u32 = h.store(|s| {
        let rows = s.search(&Default::default()).unwrap().rows;
        rows.iter().map(|r| r.reps).sum()
    });
    assert_eq!(reps, 1, "the first answer stays");
}

/// A lapse that makes a card a leech says so, as on web: the answer
/// result names the leech, and the learner dismisses the notice.
#[gpui_kit::test]
fn a_leech_is_named_after_the_answer(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/leech", "Leech", "l", 1)]);
    h.store(|s| {
        let mut p = s.deck_preset("test/leech").unwrap();
        p.preset.leech_threshold = 1;
        p.preset.leech_action = LeechAction::Suspend;
        s.set_preset(&p).unwrap();
    });
    h.go(Route::Study(None));
    // Easy graduates the new card; due today again, Again is a lapse.
    h.keys("space 4");
    h.store(|s| {
        let spec = DueDateSpec {
            min_days: 0,
            max_days: 0,
            reset_interval: false,
        };
        s.set_due(&["test/leech:l-000:".to_string()], spec).unwrap();
    });
    h.go(Route::Study(None));
    h.keys("space 1");
    let study = h.study();
    let info = study.read_with(h.cx, |s, _| s.info().map(str::to_string));
    assert_eq!(
        info.as_deref(),
        Some("That card is a leech: it was suspended. Edit it or unsuspend it in its note.")
    );
    assert_eq!(h.suspended(), 1);
    h.click("button dismiss");
    assert_eq!(
        study.read_with(h.cx, |s, _| s.info().map(str::to_string)),
        None
    );
}

/// An import stops undo (core: undo never crosses an import). Z then
/// says so in a sentence, not as a raw core error.
#[gpui_kit::test]
fn undo_after_an_import_says_it_stops_there(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Study(None));
    h.keys("z");
    let study = h.study();
    let notice = study.read_with(h.cx, |s, _| s.notice().map(str::to_string));
    let notice = notice.expect("a notice");
    assert!(
        notice.starts_with("Not undone: the last change (") && notice.ends_with('.'),
        "{notice}"
    );
    assert_eq!(h.card().2, [0; 4]);
}

/// A card with a huge table (a 450 KB note holds 90 000 cells) froze the
/// app: each frame laid out every cell, 2 s per frame and over 1 GB in a
/// release build. The painter draws the first cells of a table and says
/// how many it leaves out.
#[gpui_kit::test]
fn a_huge_table_draws_its_first_cells_and_says_so(cx: &mut TestAppContext) {
    let cells = "<td>x".repeat(5000);
    let wide = Pkg {
        id: "test/wide",
        title: "Wide",
        notes: format!(
            "notes:\n  - {{id: w, type: prompt_response, prompt: '<table><tr>{cells}</tr></table>', answer: a}}\n"
        ),
        ..Pkg::default()
    };
    let mut h = open_with(cx, &[wide]);
    h.go(Route::Study(None));
    assert!(h.drawn("table-cell 0"));
    assert!(!h.drawn("table-cell 4999"));
    assert!(h.drawn("table-cut"));
}

/// Playing a card's audio read each file whole (up to 100 MiB) from the
/// app's database connection on the main thread, so the window froze
/// while the file loaded, and longer when a sync or an export held the
/// connection. The audio thread now reads the files on a connection of
/// its own: play returns while another thread holds the app's
/// connection.
#[gpui_kit::test]
fn playing_audio_does_not_wait_for_the_database(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    let mut pkg = plain_deck("test/audio", "Audio", "a", 0);
    pkg.notes = "notes:\n  - id: a\n    type: prompt_response\n    prompt:\n      - html: one\n        media: [{kind: audio, src: assets/audio/a.mp3}]\n    answer: x\n".into();
    pkg.assets = vec![("assets/audio/a.mp3", vec![1u8; 4096])];
    let mut h = open_with(cx, &[pkg]);
    h.state.update(h.cx, |s, _| s.start_audio());
    let shown = h.store(|s| {
        s.show_card("test/audio:a:", inza_core::render::Side::Front)
            .unwrap()
    });
    let store = h.state.read_with(h.cx, |s, _| s.store_handle());
    let released = Arc::new(AtomicBool::new(false));
    let (held_tx, held) = mpsc::channel();
    let holder = std::thread::spawn({
        let released = released.clone();
        move || {
            let guard = crate::lock(&store);
            held_tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(2));
            released.store(true, Ordering::SeqCst);
            drop(guard);
        }
    });
    held.recv().unwrap();
    h.state
        .read_with(h.cx, |s, _| s.play(&shown, &["assets/audio/a.mp3".into()]));
    assert!(
        !released.load(Ordering::SeqCst),
        "play waited for the database"
    );
    holder.join().unwrap();
}

/// Media that a sync brings for the card on screen: the card's media are
/// read again off the main thread. Before, two card reads ran on the
/// main thread (about 50 ms each for a large note) and waited for the
/// app's connection while another thread held it.
#[gpui_kit::test]
fn arrived_media_are_read_off_the_main_thread(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    let mut h = open(cx);
    h.go(Route::Study(None));
    h.keys("space");
    let store = h.state.read_with(h.cx, |s, _| s.store_handle());
    let released = Arc::new(AtomicBool::new(false));
    let (held_tx, held) = mpsc::channel();
    let holder = std::thread::spawn({
        let released = released.clone();
        move || {
            let guard = crate::lock(&store);
            held_tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(2));
            released.store(true, Ordering::SeqCst);
            drop(guard);
        }
    });
    held.recv().unwrap();
    h.state
        .update(h.cx, |_, cx| cx.emit(StateEvent::MediaFetched));
    assert!(
        !released.load(Ordering::SeqCst),
        "the main thread waited for the database"
    );
    holder.join().unwrap();
    h.run();
    assert!(h.card().1, "the card stays revealed");
}
