//! Navigation, the note editor, import, browse, deck options, stats, and
//! the palette.

use gpui_kit::TestAppContext;

use super::{Pkg, keys_deck, open, open_with, plain_deck};
use crate::app::{Route, Screen};
use crate::screens::browse::BrowseView;
use crate::screens::conflicts::{make_conflict, set_answer};
use crate::screens::deck::DeckView;
use crate::screens::edit::EditView;
use crate::screens::import::ImportView;
use crate::screens::stats::StatsView;
use crate::state::StateEvent;

#[gpui_kit::test]
fn screen_keys_open_screens_and_escape_returns_to_decks(cx: &mut TestAppContext) {
    let mut h = open(cx);
    for (keys, screen) in [
        ("secondary-2", Screen::Browse),
        ("secondary-3", Screen::Stats),
        ("secondary-4", Screen::Conflicts),
        ("secondary-,", Screen::Settings),
        ("i", Screen::Import),
    ] {
        h.keys(keys);
        assert_eq!(h.showing(), screen, "{keys}");
        // Browse opens with the focus in its search: the first Esc leaves
        // the field.
        if screen == Screen::Browse {
            h.keys("escape");
        }
        h.keys("escape");
        assert_eq!(h.showing(), Screen::Decks, "Esc from {screen:?}");
    }
    // ↵ on Decks studies every deck; Esc on Decks stays.
    h.keys("enter");
    assert_eq!(h.showing(), Screen::Study);
    h.keys("secondary-1 escape");
    assert_eq!(h.showing(), Screen::Decks);
}

/// The editor returns to where it opened: the study session goes on with
/// the same card and count; Browse keeps the selected card.
#[gpui_kit::test]
fn the_editor_returns_to_the_screen_it_opened_from(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/plain", "Plain", "p", 3)]);
    h.go(Route::Study(None));
    h.keys("space 3");
    let before = h.card();
    h.keys("e");
    assert_eq!(h.showing(), Screen::Edit);
    h.keys("escape");
    assert_eq!(h.showing(), Screen::Study);
    assert_eq!(h.card(), before);

    h.go(Route::Browse(None));
    h.keys("escape down down enter");
    assert_eq!(h.showing(), Screen::Edit);
    h.keys("escape");
    assert_eq!(h.showing(), Screen::Browse);
    let browse = h.page::<BrowseView>();
    let selected = browse.read_with(h.cx, |b, _| b.selected_card().map(str::to_string));
    let second = h.store(|s| {
        s.search(&Default::default()).unwrap().rows[1]
            .card_id
            .clone()
    });
    assert_eq!(selected, Some(second));
    // The list has the focus again.
    h.keys("down");
    assert_eq!(browse.read_with(h.cx, |b, _| b.selected_index()), Some(2));
}

/// Leaving the editor with unsaved edits needs a second Esc and keeps the
/// stored note; ⌘↵ saves, also from inside a field.
#[gpui_kit::test]
fn unsaved_edits_need_a_second_escape(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Edit("test/keys:oxygen".into()));
    let edit = h.page::<EditView>();
    let prompt = edit.read_with(h.cx, |e, _| e.part_input(0));
    h.focus(&prompt);
    h.keys("secondary-a");
    h.type_text("Oxygen?");
    // The first Esc leaves the field, the second warns.
    h.keys("escape escape");
    assert_eq!(h.showing(), Screen::Edit);
    assert!(edit.read_with(h.cx, |e, _| e.warned()));
    // Another edit after the warning asks again.
    h.focus(&prompt);
    h.type_text("!");
    h.keys("escape escape");
    assert_eq!(h.showing(), Screen::Edit);
    h.keys("escape");
    assert_eq!(h.showing(), Screen::Decks);
    assert_eq!(h.prompt("test/keys:oxygen"), "Symbol for oxygen?");

    // ⌘↵ in a field saves; then Esc leaves the field and the screen.
    h.go(Route::Edit("test/keys:oxygen".into()));
    let edit = h.page::<EditView>();
    let tags = edit.read_with(h.cx, |e, _| e.tags_input());
    h.focus(&tags);
    h.type_text("chem/elements");
    h.keys("secondary-enter");
    let tags = h.store(|s| s.note("test/keys:oxygen").unwrap().note.tags);
    assert_eq!(tags, vec!["chem/elements".to_string()]);
    h.keys("escape escape");
    assert_eq!(h.showing(), Screen::Decks);
}

/// Unsaved edits are not lost to another way out of the editor: a top bar
/// screen key, a click on a tab, or ⌘Q first warn as Esc does.
#[gpui_kit::test]
fn every_way_out_of_the_editor_warns_about_unsaved_edits(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Edit("test/keys:oxygen".into()));
    let edit = h.page::<EditView>();
    let prompt = edit.read_with(h.cx, |e, _| e.part_input(0));
    h.focus(&prompt);
    h.type_text("!");
    h.keys("secondary-1");
    assert_eq!(h.showing(), Screen::Edit);
    assert!(edit.read_with(h.cx, |e, _| e.warned()));
    // A second try leaves.
    h.keys("secondary-1");
    assert_eq!(h.showing(), Screen::Decks);

    h.go(Route::Edit("test/keys:oxygen".into()));
    let edit = h.page::<EditView>();
    let prompt = edit.read_with(h.cx, |e, _| e.part_input(0));
    h.focus(&prompt);
    h.type_text("!");
    h.click("button nav-Stats");
    assert_eq!(h.showing(), Screen::Edit);
    h.cx.dispatch_action(crate::app::Quit);
    assert_eq!(h.showing(), Screen::Edit);
    assert!(edit.read_with(h.cx, |e, _| e.warned()));
}

/// A save the core refuses (an empty required field) shows the error and
/// keeps the edit unsaved, so leaving still warns.
#[gpui_kit::test]
fn a_refused_save_keeps_the_edit_unsaved(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Edit("test/keys:oxygen".into()));
    let edit = h.page::<EditView>();
    let answer = edit.read_with(h.cx, |e, _| e.part_input(1));
    h.focus(&answer);
    h.keys("secondary-a backspace secondary-enter");
    assert!(edit.read_with(h.cx, |e, _| e.error().is_some()));
    h.keys("escape escape");
    assert_eq!(h.showing(), Screen::Edit);
    let note = h.store(|s| serde_json::to_value(s.note("test/keys:oxygen").unwrap().note));
    assert_eq!(note.unwrap()["answer"][0]["html"], "O");
}

/// ⌘O, the dialog, the preview, then ⌘↵ writes the deck.
#[gpui_kit::test]
fn import_from_the_dialog_applies_with_cmd_enter(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let path = plain_deck("test/new", "New deck", "n", 2).write(&h.dir.0.join("more"));
    h.keys("secondary-o");
    assert!(h.cx.did_prompt_for_paths());
    h.cx.simulate_path_prompt_response(move |_| Some(vec![path]));
    h.run();
    assert_eq!(h.showing(), Screen::Import);
    let import = h.page::<ImportView>();
    assert_eq!(import.read_with(h.cx, |v, _| v.stage_name()), "preview");
    h.keys("secondary-enter");
    h.run();
    assert_eq!(import.read_with(h.cx, |v, _| v.stage_name()), "done");
    let decks = h.state.read_with(h.cx, |s, _| {
        s.overview
            .decks
            .iter()
            .map(|d| (d.deck.title.clone(), d.counts.new))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        decks,
        vec![("Keys".to_string(), 2), ("New deck".to_string(), 2)]
    );
    // ⌘↵ again does not import twice.
    h.keys("secondary-enter");
    h.run();
    assert_eq!(h.state.read_with(h.cx, |s, _| s.overview.decks.len()), 2);
}

/// A deck field that the learner and the package both changed is a
/// conflict in the preview, with what the last import had (DECK §11);
/// the learner can take the package version. Before, the preview did
/// not show it, so the learner version was kept without a word, and the
/// fields that take the package version were not listed either.
#[gpui_kit::test]
fn the_preview_shows_deck_field_changes_and_conflicts(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let write = |dir: &std::path::Path, description: &str, license: &str| {
        let root = keys_deck().write(dir);
        std::fs::write(
            root.join("deck.yaml"),
            format!(
                "format: open-deck\nid: test/keys\ntitle: Keys\ndescription: {description}\nlicense: {license}\n"
            ),
        )
        .unwrap();
        root
    };
    let v1 = write(&h.dir.0.join("v1"), "D1", "L1");
    h.store(|s| {
        let p = inza_core::import::prepare_path(v1).unwrap();
        s.apply_import(&p, &Default::default()).unwrap();
        let edit = inza_core::DeckEdit {
            license: Some(Some("L1 mine".into())),
            ..Default::default()
        };
        s.edit_deck("test/keys", &edit).unwrap();
    });
    let v2 = write(&h.dir.0.join("v2"), "D2", "L2");
    h.go(Route::Import(Some(v2)));
    h.run();
    h.tall();
    assert!(
        h.drawn("deck-fields"),
        "the description takes the package version"
    );
    assert!(h.drawn("deck-base license"));
    assert!(h.drawn("version deck-mine-license"));
    h.click("version deck-pkg-license");
    h.keys("secondary-enter");
    h.run();
    let d = h.store(|s| s.deck("test/keys").unwrap());
    assert_eq!(
        (d.description.as_deref(), d.license.as_deref()),
        (Some("D2"), Some("L2"))
    );
}

/// A choice in the import preview computes the preview again off the
/// main thread. Before, the window froze for it: 527 ms per click on a
/// deck of 15 000 notes (release, --bench), longer while another thread
/// held the app's connection.
#[gpui_kit::test]
fn an_import_choice_is_previewed_off_the_main_thread(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    let mut h = open(cx);
    let path = keys_deck().write(&h.dir.0.join("again"));
    h.go(Route::Import(Some(path)));
    h.run();
    let page = h.page::<ImportView>();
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
    page.update(h.cx, |v, cx| {
        v.set_choices(
            |c| c.target = inza_core::import::DeckTarget::Separate { deck_id: None },
            cx,
        )
    });
    assert!(
        !released.load(Ordering::SeqCst),
        "the main thread waited for the database"
    );
    holder.join().unwrap();
    h.run();
    let mode = page.read_with(h.cx, |v, _| v.preview_mode());
    assert_eq!(mode, Some(inza_core::import::TargetMode::Separate));
}

/// Dropping a package opens its preview; ⌘↵ updates the deck that has
/// its ID, and a learner edit stays (DECK §11).
#[gpui_kit::test]
fn reimport_by_drop_keeps_the_learner_edit(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Edit("test/keys:oxygen".into()));
    let edit = h.page::<EditView>();
    let prompt = edit.read_with(h.cx, |e, _| e.part_input(0));
    h.focus(&prompt);
    h.keys("secondary-a");
    h.type_text("My oxygen");
    h.keys("secondary-enter escape escape");

    let mut pkg = keys_deck();
    pkg.notes = pkg.notes.replace("answer: O}", "answer: \"O (8)\"}");
    let path = pkg.write(&h.dir.0.join("v2"));
    h.go(Route::Import(Some(path)));
    h.run();
    h.keys("secondary-enter");
    h.run();
    let import = h.page::<ImportView>();
    assert_eq!(import.read_with(h.cx, |v, _| v.stage_name()), "done");
    let note = h.store(|s| serde_json::to_value(s.note("test/keys:oxygen").unwrap().note));
    let note = note.unwrap();
    assert_eq!(note["prompt"][0]["html"], "My oxygen");
    assert_eq!(note["answer"][0]["html"], "O (8)");
    assert_eq!(h.state.read_with(h.cx, |s, _| s.overview.decks.len()), 1);
}

/// The list draws only the rows in view; ↓ keeps the selected row in
/// view far down a long list.
#[gpui_kit::test]
fn browse_keeps_the_selected_row_in_view(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/many", "Many", "m", 300)]);
    h.go(Route::Browse(None));
    h.keys("escape");
    assert!(!h.drawn("row 299"), "rows out of view are not drawn");
    for _ in 0..150 {
        h.keys("down");
    }
    let browse = h.page::<BrowseView>();
    assert_eq!(browse.read_with(h.cx, |b, _| b.selected_index()), Some(149));
    let list = h.cx.debug_bounds("cards").expect("the list");
    let row =
        h.cx.debug_bounds("row 149")
            .expect("the selected row is drawn");
    assert!(
        list.top() <= row.top() && row.bottom() <= list.bottom(),
        "row {row:?} inside {list:?}"
    );
    assert!(!h.drawn("row 0"));
    // ↑ goes back one; ↓ at the end stops at the last row.
    h.keys("up");
    assert_eq!(browse.read_with(h.cx, |b, _| b.selected_index()), Some(148));
    for _ in 0..200 {
        h.keys("down");
    }
    assert_eq!(browse.read_with(h.cx, |b, _| b.selected_index()), Some(299));
    assert!(h.drawn("row 299"));
}

/// Browse has a deck select, as on web: All decks or one deck.
#[gpui_kit::test]
fn browse_picks_a_deck_from_its_select(cx: &mut TestAppContext) {
    let mut h = open_with(
        cx,
        &[
            plain_deck("test/a", "Alpha", "a", 3),
            plain_deck("test/b", "Beta", "b", 2),
        ],
    );
    h.go(Route::Browse(None));
    let browse = h.page::<BrowseView>();
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 5);
    h.click("select deck");
    // All decks, then the decks by title.
    h.click("option 2");
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 2);
    h.click("select deck");
    h.click("option 0");
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 5);
}

/// Browse holds pages of the search, not every card: at the end of a
/// long list the pages at the top are gone, and they load again when the
/// list scrolls back.
#[gpui_kit::test]
fn browse_loads_pages_as_the_list_scrolls(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, ScrollDelta, ScrollEvent, point, px};
    let mut h = open_with(cx, &[plain_deck("test/long", "Long", "l", 1500)]);
    h.go(Route::Browse(None));
    h.keys("escape");
    let browse = h.page::<BrowseView>();
    let loaded = |h: &mut super::Harness| browse.read_with(h.cx, |b, _| b.loaded_rows());
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 1500);
    assert!(loaded(&mut h) < 1500);
    let list = h.cx.debug_bounds("cards").expect("the list");
    let scroll = |h: &mut super::Harness, y: f32| {
        h.cx.simulate_event(ScrollEvent {
            position: list.center(),
            delta: ScrollDelta::Pixels(point(px(0.0), px(y))),
            ..Default::default()
        });
        h.run();
    };
    scroll(&mut h, -100_000.0);
    assert!(h.drawn("row 1499"));
    assert!(loaded(&mut h) < 1500, "the top pages went");
    let click = |h: &mut super::Harness, row: &'static str| {
        let b = h.cx.debug_bounds(row).unwrap();
        h.cx.simulate_click(b.center(), Modifiers::none());
        h.run();
        browse.read_with(h.cx, |b, _| b.selected_card().map(str::to_string))
    };
    // The last row in card ID order.
    assert_eq!(
        click(&mut h, "row 1499").as_deref(),
        Some("test/long:l-999:")
    );
    scroll(&mut h, 100_000.0);
    assert_eq!(click(&mut h, "row 0").as_deref(), Some("test/long:l-000:"));
}

/// Search narrows the list; ← → move between the state tabs (design
/// system B.4); S suspends and unsuspends the selected card.
#[gpui_kit::test]
fn browse_search_tabs_and_suspend(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/many", "Many", "m", 30)]);
    h.go(Route::Browse(None));
    let browse = h.page::<BrowseView>();
    // The search waits for the typing to pause: one search, not one per
    // key.
    h.cx.simulate_input("m 0");
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 30);
    h.type_text("2");
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 10);
    // ↵ in the search goes to the list and selects the first card.
    h.keys("enter s");
    assert_eq!(h.suspended(), 1);
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 10);
    // All → New → Learning → Review → Suspended → Archived.
    h.keys("right right right right");
    assert_eq!(browse.read_with(h.cx, |b, _| b.tab_name()), "Suspended");
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 1);
    // → stops at the last tab.
    h.keys("right right");
    assert_eq!(browse.read_with(h.cx, |b, _| b.tab_name()), "Archived");
    h.keys("left");
    assert_eq!(browse.read_with(h.cx, |b, _| b.tab_name()), "Suspended");
    h.keys("down s");
    assert_eq!(h.suspended(), 0);
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 0);
    h.keys("left left left");
    assert_eq!(browse.read_with(h.cx, |b, _| b.tab_name()), "New");
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 10);
    // In the search field, ← and → move the cursor, not the tab.
    let search = browse.read_with(h.cx, |b, _| b.search_input());
    h.focus(&search);
    h.keys("left");
    assert_eq!(browse.read_with(h.cx, |b, _| b.tab_name()), "New");
}

fn preset_new_per_day(h: &mut super::Harness, deck: &str) -> u32 {
    h.store(|s| s.deck_preset(deck).unwrap().preset.new_per_day)
}

/// Deck options save typed values, refuse invalid ones, and give a deck
/// its own preset without changing the decks that shared it.
#[gpui_kit::test]
fn deck_options_save_validate_and_separate(cx: &mut TestAppContext) {
    let mut h = open_with(
        cx,
        &[
            plain_deck("test/a", "Alpha", "a", 2),
            plain_deck("test/b", "Beta", "b", 2),
        ],
    );
    let default = preset_new_per_day(&mut h, "test/b");
    h.tall();
    h.go(Route::Deck("test/a".into()));
    let deck = h.page::<DeckView>();
    let field = deck.read_with(h.cx, |d, _| d.new_per_day_input());
    h.focus(&field);
    h.keys("secondary-a");
    h.type_text("abc");
    h.click("button save");
    assert!(deck.read_with(h.cx, |d, _| d.error().is_some()));
    assert_eq!(preset_new_per_day(&mut h, "test/a"), default);

    // Both decks use the default preset: give Alpha its own, then save.
    h.focus(&field);
    h.keys("secondary-a");
    h.type_text("7");
    h.click("button separate");
    assert!(!h.drawn("button separate"), "no other deck shares it now");
    assert_eq!(preset_new_per_day(&mut h, "test/a"), 7);
    assert_eq!(preset_new_per_day(&mut h, "test/b"), default);
    h.focus(&field);
    h.keys("secondary-a");
    h.type_text("9");
    h.click("button save");
    assert_eq!(
        deck.read_with(h.cx, |d, _| d.error().map(str::to_string)),
        None
    );
    assert_eq!(preset_new_per_day(&mut h, "test/a"), 9);
    assert_eq!(preset_new_per_day(&mut h, "test/b"), default);

    // Switches and segments change the preset on save.
    h.click("switch bury-new");
    h.click("seg leech-action-1");
    h.click("button save");
    let p = h.store(|s| s.deck_preset("test/a").unwrap().preset);
    assert!(p.bury_new);
    assert_eq!(p.leech_action, inza_core::sched::LeechAction::Suspend);
}

/// A sync that changes the preset shows in the form, unless the learner
/// has unsaved edits there.
#[gpui_kit::test]
fn deck_options_follow_a_sync_unless_edited(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.tall();
    h.go(Route::Deck("test/keys".into()));
    let deck = h.page::<DeckView>();
    let field = deck.read_with(h.cx, |d, _| d.new_per_day_input());
    let synced = |h: &mut super::Harness, n: u32| {
        h.store(|s| {
            let mut p = s.deck_preset("test/keys").unwrap();
            p.preset.new_per_day = n;
            s.set_preset(&p).unwrap();
        });
        h.state.update(h.cx, |_, cx| cx.emit(StateEvent::Synced));
        h.run();
    };
    synced(&mut h, 33);
    let text = |h: &mut super::Harness| field.read_with(h.cx, |i, _| i.value().to_string());
    assert_eq!(text(&mut h), "33");

    h.focus(&field);
    h.keys("secondary-a");
    h.type_text("5");
    synced(&mut h, 44);
    assert_eq!(text(&mut h), "5");
    h.click("button save");
    assert_eq!(preset_new_per_day(&mut h, "test/keys"), 5);
}

/// Stats count today's reviews for the chosen deck or all decks.
#[gpui_kit::test]
fn stats_count_reviews_per_deck(cx: &mut TestAppContext) {
    let mut h = open_with(
        cx,
        &[
            plain_deck("test/a", "Alpha", "a", 2),
            plain_deck("test/b", "Beta", "b", 2),
        ],
    );
    h.go(Route::Study(Some("test/a".into())));
    h.keys("space 3 space 1");
    h.go(Route::Stats(None));
    let reviews = |h: &mut super::Harness| {
        let stats = h.page::<StatsView>();
        stats.read_with(h.cx, |s, _| s.reviews_today())
    };
    assert_eq!(reviews(&mut h), Some(2));
    // The ReviewHeatmap: a year of days, a streak of today, and the
    // grid opens at today (the end of a year that is wider than the page).
    assert!(h.drawn("heatmap"));
    let stats = h.page::<StatsView>();
    assert_eq!(
        stats.read_with(h.cx, |s, _| s.history()),
        Some((1, 365, true))
    );
    h.go(Route::Stats(Some("test/b".into())));
    assert_eq!(reviews(&mut h), Some(0));
    // The deck menu switches to all decks.
    h.click("select deck");
    h.click("option 0");
    assert_eq!(reviews(&mut h), Some(2));
}

#[gpui_kit::test]
fn the_palette_runs_the_chosen_command(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("secondary-k");
    h.type_text("browse keys");
    h.keys("enter");
    assert_eq!(h.showing(), Screen::Browse);
    // Esc closes the palette without running anything.
    h.keys("secondary-k escape");
    assert_eq!(h.showing(), Screen::Browse);
    // ↓ moves to the next match: "Open stats", then "Open browse".
    h.keys("escape secondary-k");
    h.type_text("open");
    h.keys("down down up enter");
    assert_eq!(h.showing(), Screen::Browse);
    // Study commands only show in a session.
    h.keys("escape secondary-k");
    h.type_text("bury");
    h.keys("enter");
    assert_eq!(h.showing(), Screen::Browse);
    assert_eq!(h.count(inza_core::StateFilter::Buried), 0);
}

#[gpui_kit::test]
fn escape_leaves_the_field_then_the_screen(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Browse(None));
    assert_eq!(h.showing(), Screen::Browse);
    // The search field has the focus; S is text there.
    h.keys("s");
    assert_eq!(h.suspended(), 0);
    h.keys("backspace escape");
    assert_eq!(h.showing(), Screen::Browse);
    // In the list, ↓ selects and S suspends.
    h.keys("down s");
    assert_eq!(h.suspended(), 1);
    h.keys("escape");
    assert_eq!(h.showing(), Screen::Decks);
}

/// The deck list reads the numbers again when the answers pause, not
/// after each one, and at once when it opens.
#[gpui_kit::test]
fn the_deck_list_counts_answers_when_it_opens(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/a", "A", "a", 3)]);
    h.go(Route::Study(Some("test/a".into())));
    h.keys("space 3");
    let done = |h: &mut super::Harness| h.state.read_with(h.cx, |s, _| s.overview.decks[0].done);
    assert_eq!(done(&mut h), 0, "no read per answer");
    h.keys("escape");
    assert_eq!(h.showing(), Screen::Decks);
    assert_eq!(done(&mut h), 1);
}

/// The deck list reads every deck in a few store calls; each row still has
/// the numbers of `queue` and `stats` for that deck alone, also for a deck
/// whose answered card was forgotten (no reps, answers still count).
#[gpui_kit::test]
fn the_deck_list_has_each_decks_own_counts(cx: &mut TestAppContext) {
    use inza_core::StudyFilter;
    use inza_core::sched::Grade;
    let mut h = open_with(
        cx,
        &[
            plain_deck("test/a", "A", "a", 3),
            plain_deck("test/b", "B", "b", 3),
            plain_deck("test/c", "C", "c", 2),
        ],
    );
    let all = StudyFilter::default();
    h.store(|s| {
        s.answer("test/a:a-000:", Grade::Good, 1000, &all).unwrap();
        s.answer("test/a:a-001:", Grade::Again, 1000, &all).unwrap();
        s.answer("test/a:a-001:", Grade::Good, 1000, &all).unwrap();
        s.answer("test/b:b-000:", Grade::Easy, 1000, &all).unwrap();
        s.forget(&["test/b:b-000:".to_string()], true).unwrap();
    });
    h.state.update(h.cx, |s, cx| s.reload(cx));
    h.run();
    let rows = h.state.read_with(h.cx, |s, _| {
        s.overview
            .decks
            .iter()
            .map(|r| (r.deck.id.clone(), r.counts, r.done, r.cards))
            .collect::<Vec<_>>()
    });
    let want = h.store(|s| {
        ["test/a", "test/b", "test/c"]
            .map(|d| {
                let f = StudyFilter {
                    decks: vec![d.to_string()],
                    tags: Vec::new(),
                };
                let st = s.stats(&f, 1).unwrap();
                (
                    d.to_string(),
                    s.queue(&f).unwrap().counts,
                    st.reviews_today,
                    st.total_cards,
                )
            })
            .to_vec()
    });
    assert_eq!(rows, want);
    assert_eq!((rows[0].2, rows[1].2, rows[2].2), (3, 1, 0));
}

/// In the smallest window the tabs do not fit: they scroll sideways under
/// the end of the bar instead of running into it.
#[gpui_kit::test]
fn the_tabs_scroll_in_a_narrow_window(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent, point, px, size};
    let mut h = open(cx);
    h.cx.simulate_resize(size(px(720.0), px(560.0)));
    h.run();
    let nav = h.cx.debug_bounds("nav").expect("the tabs");
    let search = h.cx.debug_bounds("button search").expect("search");
    assert!(nav.right() <= search.left(), "{nav:?} runs into {search:?}");
    let last = h.cx.debug_bounds("button nav-Settings").unwrap();
    assert!(last.right() > nav.right(), "Settings fits: no test");
    h.cx.simulate_event(ScrollEvent {
        position: nav.center(),
        delta: ScrollDelta::Pixels(point(px(-400.0), px(0.0))),
        ..Default::default()
    });
    h.run();
    let last = h.cx.debug_bounds("button nav-Settings").unwrap();
    assert!(
        nav.left() <= last.left() && last.right() <= nav.right() + px(0.5),
        "Settings {last:?} in view of {nav:?}"
    );
}

/// The account cannot open (here its database is not one): the app opens
/// a window that says why and what to do, with Quit, instead of exiting
/// with a line on stderr that a learner never sees.
#[gpui_kit::test]
fn an_account_that_cannot_open_gets_a_window_that_says_why(cx: &mut TestAppContext) {
    let dir = super::TempDir::new();
    std::fs::write(dir.0.join("inza.sqlite"), vec![b'x'; 8192]).unwrap();
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::AppTheme::set(false, cx);
        crate::open_account(Some(dir.0.clone()), None, false, false, cx);
    });
    cx.run_until_parked();
    let windows = cx.windows();
    assert_eq!(windows.len(), 1);
    let mut cx = gpui_kit::VisualTestContext::from_window(windows[0], cx);
    cx.run_until_parked();
    for button in ["button quit", "button reveal"] {
        assert!(cx.debug_bounds(button).is_some(), "{button}");
    }
    assert!(cx.debug_bounds("button study-all").is_none());
}

/// A package error longer than a line (here a package with no note file)
/// wraps inside its box. It ran past the box and the window, cut off in
/// the middle of the sentence.
#[gpui_kit::test]
fn a_long_package_error_wraps_in_its_box(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let pkg = h.dir.0.join("no-notes");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("deck.yaml"),
        "format: open-deck\nid: test/empty\ntitle: Empty\n",
    )
    .unwrap();
    h.go(Route::Import(Some(pkg)));
    h.run();
    let error =
        h.cx.debug_bounds("problem-message")
            .expect("the package problem");
    // The page column is 760 px wide with 24 px of padding each side.
    assert!(error.size.width <= gpui_kit::px(712.0), "{error:?}");
    assert!(
        error.size.height >= gpui_kit::px(40.0),
        "on more than one line: {error:?}"
    );
}

/// A refused package lists each problem in a row of its own, under one
/// summary, as on web; before, the whole report was one block of text.
#[gpui_kit::test]
fn each_package_problem_is_a_row(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let bad = Pkg {
        id: "test/bad",
        title: "Bad",
        notes: "notes:\n  \
         - {id: a, type: prompt_response, prompt: '<p class=\"x\">A</p>', answer: A}\n  \
         - {id: b, type: prompt_response, prompt: B, answer: B, tags: [\"jlpt/\"]}\n"
            .into(),
        ..Pkg::default()
    };
    let path = bad.write(&h.dir.0.join("packages"));
    h.go(Route::Import(Some(path)));
    h.run();
    let page = h.page::<ImportView>();
    assert_eq!(page.read_with(h.cx, |v, _| v.stage_name()), "pick");
    assert!(h.drawn("problem 0") && h.drawn("problem 1"));
    assert!(!h.drawn("problem 2"));
}

/// A change the server rejected shows its reason and the value it lost
/// (SYNC §9.5), so the learner can write it again; before, only the
/// reason showed and the value was gone from view.
#[gpui_kit::test]
fn a_rejected_change_shows_the_value_it_lost(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let key = "test/keys:oxygen";
    h.store(|s| {
        make_conflict(
            s,
            |_| {},
            |s| {
                use inza_core::{codec, deck, schema, sync::types::RecordKey};
                let k = RecordKey::new(schema::NOTE, key);
                let bad = vec![deck::Part::html(r#"<p class="x">Oxygen, written here</p>"#)];
                let body = s
                    .device()
                    .edit_body(&k, vec![(schema::note::ANSWER, codec::enc(&bad))])
                    .unwrap();
                // An old or broken build that sends what this one refuses.
                s.device_mut().config_mut().check_commits = false;
                s.device_mut().commit(vec![body], false).unwrap();
                s.device_mut().config_mut().check_commits = true;
            },
        )
    });
    h.go(Route::Conflicts);
    assert!(h.drawn("rejected 0"));
    assert!(h.drawn("lost 0"));
    let view = h.page::<crate::screens::conflicts::ConflictsView>();
    let lost = view.read_with(h.cx, |v, _| v.lost_text(0));
    assert_eq!(
        lost,
        vec![("answer".to_string(), "Oxygen, written here".to_string())]
    );
}

/// A learner writes a new value for a conflicting field (SYNC §6.2): it
/// starts as the kept value and replaces both versions.
#[gpui_kit::test]
fn a_written_value_resolves_a_sync_issue(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let key = "test/keys:oxygen";
    h.store(|s| {
        make_conflict(
            s,
            |o| set_answer(o, key, "O from the phone"),
            |s| set_answer(s, key, "O from here"),
        )
    });
    h.go(Route::Conflicts);
    h.tall();
    h.click("version new-0-0");
    h.keys("cmd-a");
    h.type_text("O (oxygen)");
    // Only the answer conflicts, so it is the one field.
    h.click("button resolve-0");
    assert!(h.store(|s| s.conflicts(true).unwrap().is_empty()));
    assert_eq!(answer_of(&mut h, key), "O (oxygen)");
}

/// On a note deleted on another device and edited here, the edit is
/// chosen at the start: "Restore with the edit" brings it back.
#[gpui_kit::test]
fn a_restore_brings_back_the_edit(cx: &mut TestAppContext) {
    let mut h = open(cx);
    let key = "test/keys:oxygen";
    h.store(|s| {
        make_conflict(
            s,
            |o| {
                o.delete_note(key).unwrap();
            },
            |s| set_answer(s, key, "O from here"),
        )
    });
    h.go(Route::Conflicts);
    h.tall();
    h.click("button restore-0");
    assert!(h.store(|s| s.conflicts(true).unwrap().is_empty()));
    assert_eq!(answer_of(&mut h, key), "O from here");
}

fn answer_of(h: &mut super::Harness, key: &str) -> String {
    h.store(|s| {
        let n = s.note(key).unwrap().note;
        match n.body {
            inza_core::deck::NoteBody::PromptResponse(p) => p.answer[0].html.clone().unwrap(),
            _ => panic!("not a prompt"),
        }
    })
}

/// The schedule of each card of the plain deck, in package order.
fn dues(h: &mut super::Harness) -> Vec<(String, inza_core::sched::Due, bool)> {
    h.store(|s| {
        let mut rows = s.search(&inza_core::SearchQuery::default()).unwrap().rows;
        rows.sort_by(|a, b| a.note_key.cmp(&b.note_key));
        rows.into_iter()
            .map(|r| (r.note_key, r.due, r.suspended))
            .collect()
    })
}

/// Space and the check boxes mark cards; each action changes only the
/// marked cards, and the marks go when it is done.
#[gpui_kit::test]
fn marked_cards_take_the_browse_actions(cx: &mut TestAppContext) {
    use inza_core::sched::Due;
    let mut h = open_with(cx, &[plain_deck("test/plain", "Plain", "p", 3)]);
    h.tall();
    h.go(Route::Browse(None));
    // The list starts in package order: p-000, p-001, p-002.
    h.keys("escape down space down space");
    assert!(h.drawn("button set-due"));
    // Set due date: in 3 to 3 days.
    h.click("button set-due");
    let form = h
        .page::<BrowseView>()
        .read_with(h.cx, |b, _| b.form_inputs());
    for input in form {
        h.focus(&input);
        h.keys("backspace");
        h.type_text("3");
    }
    h.click("button apply");
    assert!(!h.drawn("button set-due"), "the marks go");
    let day = |d: &Due| matches!(d, Due::Day { .. });
    let d = dues(&mut h);
    assert!(day(&d[0].1) && day(&d[1].1), "{d:?}");
    assert!(matches!(d[2].1, Due::New { .. }));

    // Reposition is for new cards only: with a review card marked its form
    // does not open.
    h.click("check mark 0");
    h.click("check mark 2");
    h.click("button reposition");
    assert!(!h.drawn("button apply"));
    // Forget makes the first card new again.
    h.click("check mark 2");
    h.click("button forget");
    h.click("button apply");
    let d = dues(&mut h);
    assert!(matches!(d[0].1, Due::New { .. }), "{d:?}");
    assert!(day(&d[1].1));

    // Reposition the last new card to the front.
    h.click("check mark 2");
    h.click("button reposition");
    h.click("button apply");
    let d = dues(&mut h);
    assert_eq!(d[2].1, Due::New { position: 0 }, "{d:?}");

    // Suspend, from the check box of the header: every card.
    h.click("check mark-all");
    h.click("button mark-suspend");
    assert!(dues(&mut h).iter().all(|(_, _, s)| *s));
}

/// Archived cards show only in their tab, with no marks or actions.
#[gpui_kit::test]
fn archived_cards_show_in_their_tab_without_actions(cx: &mut TestAppContext) {
    let mut h = open_with(cx, &[plain_deck("test/plain", "Plain", "p", 2)]);
    // An answered card is archived with its note (a new one is deleted).
    h.store(|s| {
        let all = inza_core::StudyFilter::default();
        s.answer(
            "test/plain:p-000:",
            inza_core::sched::Grade::Good,
            2_000,
            &all,
        )
        .unwrap();
        s.archive_note("test/plain:p-000").unwrap();
    });
    h.go(Route::Browse(None));
    let browse = h.page::<BrowseView>();
    h.keys("escape");
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 1);
    h.keys("right right right right right");
    assert_eq!(browse.read_with(h.cx, |b, _| b.tab_name()), "Archived");
    assert_eq!(browse.read_with(h.cx, |b, _| b.shown_count()), 1);
    assert!(!h.drawn("check mark-all") && !h.drawn("check mark 0"));
    h.keys("down space s");
    assert!(!h.drawn("button set-due"));
    assert!(!h.drawn("button suspend"));
    assert_eq!(h.suspended(), 0);
    assert!(
        h.store(|s| s.search(&inza_core::SearchQuery {
            include_archived: true,
            ..Default::default()
        }))
        .unwrap()
        .rows
        .iter()
        .all(|r| !r.suspended)
    );
}

fn note_status(h: &mut super::Harness, key: &str) -> inza_core::RecordStatus {
    h.store(|s| s.note(key).map(|n| n.status))
        .unwrap_or(inza_core::RecordStatus::Deleted)
}

/// Archive makes the note read-only with Restore; Delete asks once more,
/// then deletes and leaves.
#[gpui_kit::test]
fn the_editor_archives_restores_and_deletes(cx: &mut TestAppContext) {
    use inza_core::RecordStatus;
    let mut h = open(cx);
    h.tall();
    let key = "test/keys:oxygen";
    h.go(Route::Edit(key.into()));
    h.click("button archive");
    assert_eq!(note_status(&mut h, key), RecordStatus::Archived);
    assert!(h.drawn("button restore"));
    assert!(!h.drawn("button save") && !h.drawn("button delete"));
    h.click("button restore");
    assert_eq!(note_status(&mut h, key), RecordStatus::Live);
    assert!(!h.drawn("button restore"));
    h.click("button delete");
    assert_eq!(
        note_status(&mut h, key),
        RecordStatus::Live,
        "one press asks"
    );
    assert_eq!(h.showing(), Screen::Edit);
    h.click("button delete");
    assert_eq!(note_status(&mut h, key), RecordStatus::Deleted);
    assert_ne!(h.showing(), Screen::Edit);
}

/// Make cloze wraps the selected words in the next unused cloze; the
/// save says what it did to the cards.
#[gpui_kit::test]
fn make_cloze_hides_the_selected_words(cx: &mut TestAppContext) {
    let deck = Pkg {
        id: "test/cloze",
        title: "Cloze",
        notes: "notes:\n  - {id: japan, type: cloze, text: '<span data-cloze=\"c1\">Tokyo</span> is in Japan.'}\n"
            .into(),
        ..Pkg::default()
    };
    let mut h = open_with(cx, &[deck]);
    h.tall();
    let key = "test/cloze:japan";
    h.go(Route::Edit(key.into()));
    let edit = h.page::<EditView>();
    let text = edit.read_with(h.cx, |e, _| e.part_input(0));
    // No selection: it says what to do.
    h.click("button make-cloze-0");
    assert_eq!(
        edit.read_with(h.cx, |e, _| e.error().map(str::to_string)),
        Some("Select the words to hide first.".into())
    );
    let value = text.read_with(h.cx, |t, _| t.value().to_string());
    let at = value.find("Japan").unwrap();
    text.update(h.cx, |t, cx| t.set_selected_range(at..at + 5, cx));
    h.click("button make-cloze-0");
    h.click("button save");
    let html = h.store(|s| serde_json::to_value(s.note(key).unwrap().note).unwrap());
    assert_eq!(
        html["text"][0]["html"],
        r#"<span data-cloze="c1">Tokyo</span> is in <span data-cloze="c2">Japan</span>."#
    );
    assert_eq!(
        edit.read_with(h.cx, |e, _| e.result().map(str::to_string)),
        Some("Saved: 1 new card.".into())
    );
}

/// The Color tool colors the selected words with one of the seven deck
/// colors (DECK §6 Color, §11 Authoring help), as on web.
#[gpui_kit::test]
fn the_color_tool_colors_the_selected_words(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.tall();
    let key = "test/keys:oxygen";
    h.go(Route::Edit(key.into()));
    let edit = h.page::<EditView>();
    let answer = edit.read_with(h.cx, |e, _| e.part_input(1));
    h.click("select color-1");
    h.click("option 4");
    assert_eq!(
        edit.read_with(h.cx, |e, _| e.error().map(str::to_string)),
        Some("Select the words to color first.".into())
    );
    answer.update(h.cx, |t, cx| t.set_selected_range(0..1, cx));
    h.click("select color-1");
    h.click("option 4");
    h.click("button save");
    let note = h.store(|s| serde_json::to_value(s.note(key).unwrap().note).unwrap());
    assert_eq!(
        note["answer"][0]["html"],
        r#"<span style="color: blue">O</span>"#
    );
}

/// Each card of the note has a switch: off suspends that card only.
#[gpui_kit::test]
fn a_card_switch_suspends_only_that_card(cx: &mut TestAppContext) {
    let deck = Pkg {
        id: "test/rev",
        title: "Rev",
        notes: "notes:\n  - {id: hund, type: prompt_response, prompt: dog, answer: Hund, reverse: Hund}\n"
            .into(),
        ..Pkg::default()
    };
    let mut h = open_with(cx, &[deck]);
    h.tall();
    h.go(Route::Edit("test/rev:hund".into()));
    h.click("switch card reverse");
    let cards = h.store(|s| {
        s.note_cards("test/rev:hund")
            .unwrap()
            .into_iter()
            .map(|c| (c.variant, c.suspended))
            .collect::<Vec<_>>()
    });
    assert_eq!(cards.len(), 2, "{cards:?}");
    assert!(
        cards.iter().all(|(v, s)| *s == (v == "reverse")),
        "{cards:?}"
    );
}

/// Tab reaches the buttons and ↵ presses the focused one; a click does
/// not take the focus, so the screen's keys still work after it.
#[gpui_kit::test]
fn tab_reaches_buttons_and_a_click_keeps_the_screen_keys(cx: &mut TestAppContext) {
    let mut h = open(cx);
    // The top bar comes first, as on web: Decks, Browse, then the
    // screen's controls. A key press is a key down and a key up; the up
    // presses the focused button.
    h.keys("tab tab enter");
    h.cx.simulate_event(gpui_kit::KeyUpEvent {
        keystroke: gpui_kit::Keystroke::parse("enter").unwrap(),
    });
    h.run();
    assert_eq!(h.showing(), Screen::Browse);
    let browse = h.page::<BrowseView>();
    h.keys("escape down");
    h.click("button suspend");
    assert_eq!(h.suspended(), 1);
    h.keys("down");
    assert_eq!(browse.read_with(h.cx, |b, _| b.selected_index()), Some(1));
}

/// Marking every card of a search and an action on the marked cards run
/// off the main thread. Before, the window froze for them: 0.3 s to mark
/// 75 000 cards and 2.1 s to suspend them (release, --bench), longer
/// while another thread held the app's connection.
#[gpui_kit::test]
fn browse_marks_and_acts_off_the_main_thread(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    let mut h = open_with(cx, &[plain_deck("test/many", "Many", "m", 5)]);
    h.go(Route::Browse(None));
    let browse = h.page::<BrowseView>();
    let hold = |h: &mut super::Harness| {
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
        (released, holder)
    };
    let (released, holder) = hold(&mut h);
    browse.update(h.cx, |b, cx| b.toggle_mark_all(cx));
    assert!(!released.load(Ordering::SeqCst), "marking waited");
    holder.join().unwrap();
    h.run();
    assert_eq!(browse.read_with(h.cx, |b, _| b.marked_count()), 5);

    let (released, holder) = hold(&mut h);
    browse.update(h.cx, |b, cx| b.run(|s, ids| s.suspend(ids, true), cx));
    assert!(!released.load(Ordering::SeqCst), "the action waited");
    holder.join().unwrap();
    h.run();
    assert_eq!(h.suspended(), 5);
    assert_eq!(browse.read_with(h.cx, |b, _| b.marked_count()), 0);
}
