//! The app in GPUI test windows: real views on a real account database,
//! driven through key bindings, clicks on buttons, and typed text.

mod faults;
mod live;
mod screens;
mod server;
mod study;
mod sync;

use std::path::{Path, PathBuf};

use gpui_kit::{
    AppContext as _, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext, Window, px,
    size,
};
use inza_core::{SearchQuery, StateFilter, Store};

use crate::account::Account;
use crate::app::{InzaApp, Navigate, Route, Screen};
use crate::screens::study::StudyView;
use crate::state::AppState;
use crate::theme::AppTheme;

/// A directory removed at the end of the test.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "inza-desktop-test-{}-{:x}",
            std::process::id(),
            u64::from_le_bytes(b)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// A deck package: its ID, title, `notes/a.yaml`, and files under
/// `assets/`.
#[derive(Default)]
pub struct Pkg {
    pub id: &'static str,
    pub title: &'static str,
    pub notes: String,
    pub assets: Vec<(&'static str, Vec<u8>)>,
}

impl Pkg {
    pub fn write(&self, dir: &Path) -> PathBuf {
        let root = dir.join(self.id.replace('/', "-"));
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(
            root.join("deck.yaml"),
            format!(
                "format: open-deck\nid: {}\ntitle: {}\n",
                self.id, self.title
            ),
        )
        .unwrap();
        std::fs::write(root.join("notes/a.yaml"), &self.notes).unwrap();
        for (path, bytes) in &self.assets {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        root
    }
}

/// Two notes in package order: a plain prompt, then one with a typed
/// answer.
pub fn keys_deck() -> Pkg {
    Pkg {
        id: "test/keys",
        title: "Keys",
        notes: "notes:\n  \
         - {id: oxygen, type: prompt_response, prompt: \"Symbol for oxygen?\", answer: O}\n  \
         - {id: tisch, type: prompt_response, prompt: table, answer: der Tisch, typed: der Tisch}\n"
            .into(),
        ..Pkg::default()
    }
}

/// `n` plain notes `<prefix>-000`, `<prefix>-001`, … in that order.
pub fn plain_deck(id: &'static str, title: &'static str, prefix: &str, n: usize) -> Pkg {
    let mut notes = String::from("notes:\n");
    for i in 0..n {
        notes.push_str(&format!(
            "  - {{id: {prefix}-{i:03}, type: prompt_response, prompt: \"{prefix} {i:03}\", answer: \"answer {i:03}\"}}\n"
        ));
    }
    Pkg {
        id,
        title,
        notes,
        ..Pkg::default()
    }
}

pub struct Harness<'a> {
    pub app: Entity<InzaApp>,
    pub state: Entity<AppState>,
    pub cx: &'a mut VisualTestContext,
    pub dir: TempDir,
}

/// The app on an account with the keys deck.
pub fn open(cx: &mut TestAppContext) -> Harness<'_> {
    open_with(cx, &[keys_deck()])
}

/// The app on an account with these decks imported.
pub fn open_with<'a>(cx: &'a mut TestAppContext, decks: &[Pkg]) -> Harness<'a> {
    let dir = TempDir::new();
    let acct = Account::open(dir.0.join("account")).unwrap();
    let mut store = acct.open_store().unwrap();
    for pkg in decks {
        let path = pkg.write(&dir.0.join("packages"));
        let prepared = inza_core::import::prepare_path(path).unwrap();
        store.apply_import(&prepared, &Default::default()).unwrap();
    }
    cx.update(|cx| {
        gpui_kit::init(cx);
        AppTheme::set(false, cx);
        crate::bind_keys(cx);
    });
    let state = cx.new(|cx| AppState::new(store, acct, false, cx));
    let s = state.clone();
    let (app, cx) = cx.add_window_view(|window, cx| InzaApp::new(s, window, cx));
    // The first read of the overview.
    cx.run_until_parked();
    Harness {
        app,
        state,
        cx,
        dir,
    }
}

impl Harness<'_> {
    pub fn go(&mut self, route: Route) {
        self.cx.dispatch_action(Navigate(route));
    }

    pub fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
    }

    /// Text typed into the focused field, then a pause (a search waits
    /// for one).
    pub fn type_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.cx
            .executor()
            .advance_clock(std::time::Duration::from_secs(1));
        self.cx.run_until_parked();
    }

    /// Clicks the middle of the element with this debug selector, such as
    /// `button save` (see `ui::button`).
    pub fn click(&mut self, selector: &'static str) {
        self.cx.run_until_parked();
        let bounds = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("nothing drawn as {selector:?}"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
    }

    pub fn drawn(&mut self, selector: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).is_some()
    }

    /// Focuses a text field, as a click on it would.
    pub fn focus<V: Focusable>(&mut self, input: &Entity<V>) {
        let input = input.clone();
        self.cx
            .update(|window: &mut Window, cx| input.read(cx).focus_handle(cx).focus(window, cx));
    }

    /// A window tall enough for the longest screen, so every button is in
    /// view.
    pub fn tall(&mut self) {
        self.cx.simulate_resize(size(px(1180.0), px(2400.0)));
    }

    pub fn run(&mut self) {
        self.cx.run_until_parked();
    }

    pub fn store<R>(&mut self, f: impl FnOnce(&mut Store) -> R) -> R {
        self.state.read_with(self.cx, |s, _| f(&mut s.store()))
    }

    pub fn showing(&mut self) -> Screen {
        self.app.read_with(self.cx, |a, _| a.showing())
    }

    /// The screen on show, as `V`.
    pub fn page<V: 'static>(&mut self) -> Entity<V> {
        self.app
            .read_with(self.cx, |a, _| a.page::<V>())
            .unwrap_or_else(|| panic!("not on {}", std::any::type_name::<V>()))
    }

    pub fn study(&mut self) -> Entity<StudyView> {
        self.app
            .read_with(self.cx, |a, _| a.study().cloned())
            .expect("a study session")
    }

    /// (card id, revealed, answers by grade).
    pub fn card(&mut self) -> (Option<String>, bool, [u32; 4]) {
        let study = self.study();
        study.read_with(self.cx, |s, _| {
            (s.card_id().map(str::to_string), s.is_revealed(), s.tally())
        })
    }

    pub fn count(&mut self, state: StateFilter) -> usize {
        let q = SearchQuery {
            state: Some(state),
            ..SearchQuery::default()
        };
        self.store(|s| s.search(&q).unwrap().rows.len())
    }

    pub fn suspended(&mut self) -> usize {
        self.count(StateFilter::Suspended)
    }

    /// The prompt HTML of a note.
    pub fn prompt(&mut self, key: &str) -> String {
        self.store(|s| {
            let note = serde_json::to_value(s.note(key).unwrap().note).unwrap();
            note["prompt"][0]["html"].as_str().unwrap().to_string()
        })
    }
}
