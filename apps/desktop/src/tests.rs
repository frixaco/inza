//! The app driven through its key bindings in a test window: which keys
//! reach which screen, and that keys typed in a field stay in the field.

use std::path::{Path, PathBuf};

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use inza_core::{SearchQuery, StateFilter};

use crate::account::Account;
use crate::app::{InzaApp, Navigate, Route};
use crate::screens::study::StudyView;
use crate::state::AppState;
use crate::theme::AppTheme;

/// A data directory removed at the end of the test.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        let n: u64 = rand_u64();
        let dir =
            std::env::temp_dir().join(format!("inza-desktop-test-{}-{n:x}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).unwrap();
    u64::from_le_bytes(b)
}

impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Two notes in package order: a plain prompt, then one with a typed
/// answer.
fn write_package(dir: &Path) {
    std::fs::create_dir_all(dir.join("notes")).unwrap();
    std::fs::write(
        dir.join("deck.yaml"),
        "format: open-deck\nid: test/keys\ntitle: Keys\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("notes/a.yaml"),
        "notes:\n  \
         - {id: oxygen, type: prompt_response, prompt: \"Symbol for oxygen?\", answer: O}\n  \
         - {id: tisch, type: prompt_response, prompt: table, answer: der Tisch, typed: der Tisch}\n",
    )
    .unwrap();
}

struct Harness<'a> {
    app: Entity<InzaApp>,
    state: Entity<AppState>,
    cx: &'a mut VisualTestContext,
    _dir: TempDir,
}

fn open(cx: &mut TestAppContext) -> Harness<'_> {
    let dir = TempDir::new();
    write_package(&dir.0.join("package"));
    let acct = Account::open(dir.0.join("account")).unwrap();
    let mut store = acct.open_store().unwrap();
    let prepared = inza_core::import::prepare_path(dir.0.join("package")).unwrap();
    store.apply_import(&prepared, &Default::default()).unwrap();
    cx.update(|cx| {
        gpui_kit::init(cx);
        AppTheme::set(false, cx);
        crate::bind_keys(cx);
    });
    let state = cx.new(|cx| AppState::new(store, acct, false, cx));
    let s = state.clone();
    let (app, cx) = cx.add_window_view(|window, cx| InzaApp::new(s, window, cx));
    Harness {
        app,
        state,
        cx,
        _dir: dir,
    }
}

impl Harness<'_> {
    fn go(&mut self, route: Route) {
        self.cx.dispatch_action(Navigate(route));
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
    }

    fn study(&mut self) -> Entity<StudyView> {
        self.app
            .read_with(self.cx, |a, _| a.study().cloned())
            .expect("a study session")
    }

    fn showing(&mut self) -> &'static str {
        self.app.read_with(self.cx, |a, _| a.showing())
    }

    /// (card id, revealed, answers by grade).
    fn card(&mut self) -> (Option<String>, bool, [u32; 4]) {
        let study = self.study();
        study.read_with(self.cx, |s, _| {
            (s.card_id().map(str::to_string), s.is_revealed(), s.tally())
        })
    }

    fn suspended(&mut self) -> usize {
        let q = SearchQuery {
            state: Some(StateFilter::Suspended),
            ..SearchQuery::default()
        };
        self.state
            .read_with(self.cx, |s, _| s.store().search(&q).unwrap().len())
    }
}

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
    assert_eq!(h.card(), (first, false, [0; 4]));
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

#[gpui_kit::test]
fn escape_leaves_the_field_then_the_screen(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.go(Route::Browse(None));
    assert_eq!(h.showing(), "browse");
    // The search field has the focus; S is text there.
    h.keys("s");
    assert_eq!(h.suspended(), 0);
    h.keys("backspace escape");
    assert_eq!(h.showing(), "browse");
    // In the list, ↓ selects and S suspends.
    h.keys("down s");
    assert_eq!(h.suspended(), 1);
    h.keys("escape");
    assert_eq!(h.showing(), "decks");
}

#[gpui_kit::test]
fn the_palette_runs_the_chosen_command(cx: &mut TestAppContext) {
    let mut h = open(cx);
    h.keys("secondary-k");
    h.cx.simulate_input("browse keys");
    h.keys("enter");
    assert_eq!(h.showing(), "browse");
    // Esc closes the palette without running anything.
    h.keys("secondary-k escape");
    assert_eq!(h.showing(), "browse");
}
