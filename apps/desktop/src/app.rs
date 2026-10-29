//! The Inza window: a top bar (brand, screens, sync badge, ⌘K) over one
//! screen at a time, the command palette, and the shared state the screens
//! read (store, account, sync status, deck counts).
//!
//! Screens follow the web app (the visual reference) and the design system:
//! Decks, Study, Import, Browse, Conflicts, Settings, and Edit note. Each
//! lives in `screens/`.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use futures::StreamExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use inza_core::sched::DueCounts;
use inza_core::{DeckView, Store, StudyFilter};

use crate::account::{Account, ThemeChoice};
use crate::audio::Audio;
use crate::media::ImageCache;
use crate::net::Prompt;
use crate::screens::browse::BrowseState;
use crate::screens::conflicts::ConflictsState;
use crate::screens::edit::EditState;
use crate::screens::import::ImportState;
use crate::screens::settings::SettingsState;
use crate::screens::study::StudyState;
use crate::sync::{Event, SyncHandle};
use crate::theme::{AppTheme, FONT_UI, Palette};
use crate::ui::{self, Badge, Btn, Size};

gpui_kit::actions!(
    inza,
    [
        Quit,
        OpenSettings,
        ImportDeck,
        SyncNow,
        ShowDecks,
        ShowBrowse,
        ShowConflicts,
        ToggleTheme,
        OpenGallery,
        TogglePalette
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Decks,
    Study,
    Import,
    Browse,
    Conflicts,
    Settings,
    Edit,
}

/// A deck with today's numbers (DeckRow).
#[derive(Clone)]
pub struct DeckRow {
    pub deck: DeckView,
    pub counts: DueCounts,
    pub done: u32,
    pub cards: u32,
}

#[derive(Default)]
pub struct SyncStatus {
    pub syncing: bool,
    pub last_ok: Option<SystemTime>,
    pub error: Option<String>,
    pub unacked: usize,
    pub signing_in: bool,
    pub prompt: Option<Prompt>,
    pub sign_in_error: Option<String>,
}

pub struct InzaApp {
    pub store: Arc<Mutex<Store>>,
    pub acct: Arc<Mutex<Account>>,
    /// `None` offscreen (screenshots): no sync, audio, or menu bar item.
    pub sync: Option<SyncHandle>,
    pub audio: Option<Rc<Audio>>,
    pub images: ImageCache,
    pub focus: FocusHandle,
    pub screen: Screen,
    pub decks: Vec<DeckRow>,
    pub all: DueCounts,
    pub open_conflicts: usize,
    pub sync_status: SyncStatus,
    pub study: Option<StudyState>,
    pub import: ImportState,
    pub browse: BrowseState,
    pub conflicts: ConflictsState,
    pub settings: SettingsState,
    pub edit: Option<EditState>,
    pub palette: Option<PaletteState>,
    pub error: Option<String>,
    /// A mouse press on the top bar that may become a window drag.
    drag_window: bool,
    _subs: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

pub struct PaletteState {
    pub input: Entity<InputState>,
    pub selected: usize,
}

#[derive(Clone)]
pub enum PaletteAction {
    Study(Option<String>),
    Browse(Option<String>),
    Import,
    Screen(Screen),
    Sync,
    Theme,
    Gallery,
}

pub struct Command {
    pub verb: &'static str,
    pub object: String,
    pub meta: String,
    pub action: PaletteAction,
}

impl InzaApp {
    pub fn new(
        store: Arc<Mutex<Store>>,
        acct: Arc<Mutex<Account>>,
        live: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let (sync, audio) = if live {
            let (handle, mut events) = crate::sync::start(acct.clone());
            let task = cx.spawn_in(window, async move |this, cx| {
                while let Some(ev) = events.next().await {
                    if this
                        .update_in(cx, |this, window, cx| this.on_sync_event(ev, window, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            (Some((handle, task)), Some(Rc::new(Audio::start())))
        } else {
            (None, None)
        };
        let mut tasks = Vec::new();
        let sync = sync.map(|(h, t)| {
            tasks.push(t);
            h
        });
        let browse = BrowseState::new(window, cx);
        let settings = SettingsState::new(&acct.lock().unwrap(), &store.lock().unwrap(), window, cx);
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&browse.input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.reload_browse(cx);
            }
        }));
        subs.push(cx.observe_window_appearance(window, |this, window, cx| {
            this.apply_theme(window, cx);
        }));
        // ⌘↵ saves a note even while a field has focus. Interceptors run
        // before key bindings; a textarea's own ⌘↵ binding would insert a
        // newline first.
        let this = cx.weak_entity();
        let id = window.window_handle().window_id();
        subs.push(cx.intercept_keystrokes(move |ev, window, cx| {
            let k = &ev.keystroke;
            if window.window_handle().window_id() != id || !k.modifiers.platform || k.key != "enter" {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if this.screen == Screen::Edit && this.palette.is_none() {
                    this.save_edit(window, cx);
                    cx.stop_propagation();
                }
            });
        }));
        let mut app = InzaApp {
            store,
            acct,
            sync,
            audio,
            images: ImageCache::default(),
            focus,
            screen: Screen::Decks,
            decks: Vec::new(),
            all: DueCounts::default(),
            open_conflicts: 0,
            sync_status: SyncStatus::default(),
            study: None,
            import: ImportState::default(),
            browse,
            conflicts: ConflictsState::default(),
            settings,
            edit: None,
            palette: None,
            error: None,
            drag_window: false,
            _subs: subs,
            _tasks: tasks,
        };
        app.apply_theme(window, cx);
        app.reload(cx);
        app
    }

    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap()
    }

    // ---- theme ----

    pub fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = self.acct.lock().unwrap().cfg.theme;
        let dark = match choice {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        if AppTheme::palette(cx).dark != dark || cx.try_global::<AppTheme>().is_none() {
            AppTheme::set(dark, cx);
        }
        cx.notify();
    }

    pub fn set_theme(&mut self, choice: ThemeChoice, window: &mut Window, cx: &mut Context<Self>) {
        {
            let mut a = self.acct.lock().unwrap();
            a.cfg.theme = choice;
            if let Err(e) = a.save() {
                self.error = Some(e);
            }
        }
        self.apply_theme(window, cx);
    }

    pub fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = AppTheme::palette(cx).dark;
        self.set_theme(if dark { ThemeChoice::Light } else { ThemeChoice::Dark }, window, cx);
    }

    // ---- data ----

    /// Reloads what the deck list, the top bar, and the menu bar show.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let r = (|| -> inza_core::Result<(Vec<DeckRow>, DueCounts, usize, usize)> {
            let mut s = self.store();
            let mut rows = Vec::new();
            for deck in s.decks()? {
                if deck.status != inza_core::RecordStatus::Live {
                    continue;
                }
                let filter = StudyFilter {
                    decks: vec![deck.id.clone()],
                    tags: Vec::new(),
                };
                let q = s.queue(&filter)?;
                let st = s.stats(&filter, 1)?;
                rows.push(DeckRow {
                    deck,
                    counts: q.counts,
                    done: st.reviews_today,
                    cards: st.total_cards,
                });
            }
            rows.sort_by_key(|r| r.deck.title.to_lowercase());
            let all = s.queue(&StudyFilter::default())?.counts;
            let conflicts = s.conflicts(true)?.len();
            let unacked = s.device().unacked().unwrap_or(0);
            Ok((rows, all, conflicts, unacked))
        })();
        match r {
            Ok((rows, all, conflicts, unacked)) => {
                self.decks = rows;
                self.all = all;
                self.open_conflicts = conflicts;
                self.sync_status.unacked = unacked;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        if self.sync.is_some() {
            crate::status::set_due(self.all.new + self.all.learning + self.all.review);
        }
        cx.notify();
    }

    /// A local change was written: refresh counts and sync soon.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &self.sync {
            s.changed();
        }
        self.reload(cx);
    }

    fn on_sync_event(&mut self, ev: Event, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            Event::Started => self.sync_status.syncing = true,
            Event::Finished(r) => {
                self.sync_status.syncing = false;
                match r {
                    Ok(sum) => {
                        self.open_conflicts = sum.open_conflicts;
                        self.sync_status.error = None;
                        self.sync_status.last_ok = Some(SystemTime::now());
                    }
                    Err(e) => self.sync_status.error = Some(e),
                }
                self.reload(cx);
                if self.screen == Screen::Conflicts {
                    self.reload_conflicts(cx);
                }
                if self.screen == Screen::Settings {
                    self.settings.refresh_user(&self.store.lock().unwrap(), window, cx);
                }
                if self.screen == Screen::Study {
                    self.study_after_sync(window, cx);
                }
            }
            Event::Prompt(p) => {
                match &p {
                    Prompt::OpenUrl(url) => cx.open_url(url),
                    Prompt::DeviceCode { uri, .. } => cx.open_url(uri),
                }
                self.sync_status.prompt = Some(p);
            }
            Event::MediaFetched => {
                if self.screen == Screen::Study {
                    self.study_refresh_media(cx);
                }
            }
            Event::SignedIn(r) => {
                self.sync_status.signing_in = false;
                self.sync_status.prompt = None;
                match r {
                    Ok(_) => self.sync_status.sign_in_error = None,
                    Err(e) => self.sync_status.sign_in_error = Some(e),
                }
            }
        }
        cx.notify();
    }

    pub fn sync_now(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &self.sync {
            s.now();
        }
        cx.notify();
    }

    // ---- navigation ----

    pub fn go(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Study
            && screen != Screen::Study
            && screen != Screen::Edit
            && let Some(a) = &self.audio
        {
            a.stop();
        }
        self.screen = screen;
        self.error = None;
        match screen {
            Screen::Decks => self.reload(cx),
            Screen::Browse => self.reload_browse(cx),
            Screen::Conflicts => self.reload_conflicts(cx),
            Screen::Settings => {
                self.settings.refresh_user(&self.store.lock().unwrap(), window, cx)
            }
            _ => {}
        }
        if screen == Screen::Browse {
            // Type to search right away; Esc returns focus to the app.
            self.browse.input.update(cx, |i, cx| i.focus(window, cx));
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    // ---- palette ----

    pub fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search decks and commands"));
        input.update(cx, |i, cx| i.focus(window, cx));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change)
                && let Some(p) = &mut this.palette
            {
                p.selected = 0;
                cx.notify();
            }
        });
        self._subs.push(sub);
        self.palette = Some(PaletteState { input, selected: 0 });
        cx.notify();
    }

    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub fn commands(&self, cx: &App) -> Vec<Command> {
        let mut out = Vec::new();
        for d in &self.decks {
            let left = d.counts.new + d.counts.learning + d.counts.review;
            out.push(Command {
                verb: "Study",
                object: d.deck.title.clone(),
                meta: format!("{} left", ui::fmt_int(left)),
                action: PaletteAction::Study(Some(d.deck.id.clone())),
            });
        }
        for d in &self.decks {
            out.push(Command {
                verb: "Browse",
                object: d.deck.title.clone(),
                meta: format!("{} · {} · {}", d.counts.new, d.counts.learning, d.counts.review),
                action: PaletteAction::Browse(Some(d.deck.id.clone())),
            });
        }
        let dark = AppTheme::palette(cx).dark;
        let fixed: [(&'static str, &str, PaletteAction); 9] = [
            ("Study", "all decks", PaletteAction::Study(None)),
            ("Import", "deck package…", PaletteAction::Import),
            ("Open", "browse", PaletteAction::Browse(None)),
            ("Open", "conflicts", PaletteAction::Screen(Screen::Conflicts)),
            ("Open", "settings", PaletteAction::Screen(Screen::Settings)),
            ("Open", "decks", PaletteAction::Screen(Screen::Decks)),
            ("Sync", "now", PaletteAction::Sync),
            ("Switch", if dark { "to light theme" } else { "to dark theme" }, PaletteAction::Theme),
            ("Open", "card fixtures (debug)", PaletteAction::Gallery),
        ];
        for (verb, object, action) in fixed {
            out.push(Command {
                verb,
                object: object.to_string(),
                meta: String::new(),
                action,
            });
        }
        out
    }

    pub fn palette_items(&self, cx: &App) -> Vec<Command> {
        let Some(p) = &self.palette else { return Vec::new() };
        let needle = p.input.read(cx).value().trim().to_lowercase();
        self.commands(cx)
            .into_iter()
            .filter(|c| {
                needle.is_empty()
                    || c.object.to_lowercase().contains(&needle)
                    || c.verb.to_lowercase().starts_with(&needle)
            })
            .collect()
    }

    pub fn run_command(&mut self, action: PaletteAction, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        match action {
            PaletteAction::Study(deck) => self.start_study(deck, window, cx),
            PaletteAction::Browse(deck) => {
                self.browse.deck = deck;
                self.go(Screen::Browse, window, cx);
            }
            PaletteAction::Import => self.go(Screen::Import, window, cx),
            PaletteAction::Screen(s) => self.go(s, window, cx),
            PaletteAction::Sync => self.sync_now(cx),
            PaletteAction::Theme => self.toggle_theme(window, cx),
            PaletteAction::Gallery => crate::open_gallery(cx),
        }
    }

    // ---- keys ----

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let m = &ev.keystroke.modifiers;
        if self.palette.is_some() {
            let n = self.palette_items(cx).len();
            match key {
                "escape" => self.close_palette(window, cx),
                "down" | "up" => {
                    if let Some(p) = &mut self.palette
                        && n > 0
                    {
                        let cur = p.selected.min(n - 1);
                        p.selected = if key == "down" { (cur + 1) % n } else { (cur + n - 1) % n };
                    }
                    cx.notify();
                }
                "enter" => {
                    let sel = self.palette.as_ref().map_or(0, |p| p.selected);
                    let items = self.palette_items(cx);
                    if let Some(c) = items.get(sel.min(items.len().saturating_sub(1))) {
                        let action = c.action.clone();
                        self.run_command(action, window, cx);
                    }
                }
                "k" if m.platform => self.close_palette(window, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if m.platform && key == "k" {
            self.open_palette(window, cx);
            cx.stop_propagation();
            return;
        }
        let root = self.focus.is_focused(window);
        // With a field focused, the keystroke interceptor in `new` saves.
        if self.screen == Screen::Edit && m.platform && key == "enter" {
            self.save_edit(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.screen == Screen::Import
            && m.platform
            && key == "enter"
            && matches!(self.import.stage, crate::screens::import::ImportStage::Preview)
        {
            self.apply_import(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.screen == Screen::Study && m.platform && key == "z" && root {
            self.undo(window, cx);
            cx.stop_propagation();
            return;
        }
        if m.platform || m.control || m.alt || m.function {
            return;
        }
        if key == "escape" {
            if !root {
                self.focus.focus(window, cx);
            } else if self.screen == Screen::Edit {
                self.leave_edit(window, cx);
            } else if self.screen != Screen::Decks {
                self.go(Screen::Decks, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if !root {
            if self.screen == Screen::Study && key == "enter" {
                self.reveal(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        let handled = match self.screen {
            Screen::Decks => match key {
                "i" => {
                    self.go(Screen::Import, window, cx);
                    true
                }
                "enter" if self.all.new + self.all.learning + self.all.review > 0 => {
                    self.start_study(None, window, cx);
                    true
                }
                _ => false,
            },
            Screen::Study => self.study_key(key, window, cx),
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }

    // ---- top bar ----

    fn topbar(&self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nav: [(&str, Screen); 5] = [
            ("Decks", Screen::Decks),
            ("Browse", Screen::Browse),
            ("Import", Screen::Import),
            ("Conflicts", Screen::Conflicts),
            ("Settings", Screen::Settings),
        ];
        let mut row = div().flex().flex_1().min_w(px(0.0)).gap(px(2.0));
        for (label, screen) in nav {
            let on = self.screen == screen
                || (screen == Screen::Decks && self.screen == Screen::Study)
                || (screen == Screen::Browse && self.screen == Screen::Edit);
            let label: SharedString = if screen == Screen::Conflicts && self.open_conflicts > 0 {
                format!("Conflicts {}", self.open_conflicts).into()
            } else {
                label.into()
            };
            let mut b = ui::button(SharedString::from(format!("nav-{screen:?}")), label, Btn::Ghost, Size::Sm, p)
                .on_click(cx.listener(move |this, _, window, cx| this.go(screen, window, cx)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if on {
                b = b.bg(p.hover).text_color(p.ink);
            }
            row = row.child(b);
        }
        // The window title bar is transparent, so this bar is the title
        // bar: it moves the window and leaves room for the traffic lights.
        let left = if cfg!(target_os = "macos") && !window.is_fullscreen() { 104.0 } else { 24.0 };
        div()
            .id("topbar")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .h(px(60.0))
            .pl(px(left))
            .pr(px(24.0))
            .border_b_1()
            .border_color(p.line)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, window, _| {
                if e.click_count == 2 {
                    window.titlebar_double_click();
                } else {
                    this.drag_window = true;
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag_window = false))
            .on_mouse_move(cx.listener(|this, _, window, _| {
                if this.drag_window {
                    this.drag_window = false;
                    window.start_window_move();
                }
            }))
            .child(
                div()
                    .id("brand")
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .mr(px(12.0))
                    .cursor_pointer()
                    .child(div().size(px(10.0)).rounded(px(3.0)).bg(p.orange))
                    .child(ui::text("Inza", 16.0, 16.0, FontWeight::SEMIBOLD, p.ink))
                    .on_click(cx.listener(|this, _, window, cx| this.go(Screen::Decks, window, cx)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            )
            .child(row)
            .child(
                div()
                    .id("topbar-end")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(self.sync_badge(p, cx))
                    .child(ui::hint_side(
                        ui::button("search", "Search", Btn::Ghost, Size::Sm, p)
                            .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx))),
                        mod_key("K"),
                        p,
                    )),
            )
    }

    fn sync_badge(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.sync_status;
        let signed_in = self.acct.lock().unwrap().signed_in();
        let (label, kind) = if !signed_in {
            ("Local only", Badge::Neutral)
        } else if s.syncing {
            ("Syncing…", Badge::Neutral)
        } else if s.error.is_some() {
            ("Not synced", Badge::Learn)
        } else if s.unacked > 0 {
            ("Not synced", Badge::Warn)
        } else {
            ("Synced", Badge::Neutral)
        };
        div()
            .id("sync-badge")
            .cursor_pointer()
            .child(ui::badge(label, kind, p))
            .on_click(cx.listener(|this, _, window, cx| this.go(Screen::Settings, window, cx)))
            .into_any_element()
    }

    fn palette_view(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.palette.as_ref()?;
        let items = self.palette_items(cx);
        let cur = state.selected.min(items.len().saturating_sub(1));
        let needle = state.input.read(cx).value().trim().to_lowercase();
        let mut list = div().flex().flex_col().gap(px(2.0)).px(px(8.0)).pb(px(8.0));
        if items.is_empty() {
            list = list.child(
                div()
                    .px(px(10.0))
                    .pt(px(12.0))
                    .pb(px(16.0))
                    .child(ui::small(format!("No deck or command matches “{needle}”."), p)),
            );
        }
        for (i, c) in items.iter().enumerate().take(12) {
            let selected = i == cur;
            let action = c.action.clone();
            let mut name = div().flex().flex_1().min_w(px(0.0)).overflow_hidden().whitespace_nowrap().gap(px(5.0));
            name = name.child(ui::text(c.verb, 16.0, 24.0, FontWeight::NORMAL, p.ink));
            name = name.child(highlight(&c.object, &needle, p));
            let mut row = div()
                .id(("palette-item", i))
                .flex()
                .items_center()
                .gap(px(12.0))
                .min_h(px(44.0))
                .px(px(10.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .child(name)
                .child(ui::meta(c.meta.clone(), p).whitespace_nowrap())
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if let Some(pal) = &mut this.palette
                        && pal.selected != i
                    {
                        pal.selected = i;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.run_command(action.clone(), window, cx)));
            if selected {
                row = row.bg(p.hover).child(ui::kbd("↵", p, false));
            } else {
                row = row.child(div().w(px(22.0)));
            }
            list = list.child(row);
        }
        let foot_item = |keys: &[&'static str], label: &'static str| {
            let mut d = div().flex().items_center().gap(px(4.0));
            for k in keys {
                d = d.child(ui::kbd(*k, p, false));
            }
            d.child(ui::meta(label, p))
        };
        let panel = div()
            .id("palette")
            .w(px(600.0))
            .flex()
            .flex_col()
            .bg(p.surface)
            .border_1()
            .border_color(p.line)
            .rounded(px(14.0))
            .overflow_hidden()
            .shadow(vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.3),
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(32.0),
                spread_radius: px(-12.0),
                inset: false,
            }])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .h(px(56.0))
                    .px(px(16.0))
                    .border_b_1()
                    .border_color(p.line)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(18.0))
                            .child(gpui_kit::component::input::Input::new(&state.input).appearance(false)),
                    )
                    .child(ui::kbd("Esc", p, false)),
            )
            .child(div().px(px(16.0)).pt(px(12.0)).pb(px(6.0)).child(ui::legend("Decks and commands", p)))
            .child(list)
            .child(
                div()
                    .flex()
                    .gap(px(20.0))
                    .px(px(16.0))
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(p.line)
                    .child(foot_item(&["↑", "↓"], "move"))
                    .child(foot_item(&["↵"], "run"))
                    .child(foot_item(&["Esc"], "close")),
            );
        Some(
            div()
                .id("scrim")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(p.scrim)
                .flex()
                .flex_col()
                .items_center()
                .pt(relative(0.12))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
                )
                .child(panel)
                .into_any_element(),
        )
    }
}

/// The palette item text with the match in bold.
fn highlight(s: &str, needle: &str, p: &Palette) -> Div {
    let lower = s.to_lowercase();
    let at = if needle.is_empty() { None } else { lower.find(needle) };
    let t = |s: String, bold: bool| {
        ui::text(s, 16.0, 24.0, if bold { FontWeight::BOLD } else { FontWeight::NORMAL }, p.ink)
    };
    match at {
        Some(i) if s.is_char_boundary(i) && s.is_char_boundary(i + needle.len()) => div()
            .flex()
            .child(t(s[..i].to_string(), false))
            .child(t(s[i..i + needle.len()].to_string(), true))
            .child(t(s[i + needle.len()..].to_string(), false)),
        _ => div().child(t(s.to_string(), false)),
    }
}

/// `⌘K` on macOS, `Ctrl K` elsewhere.
pub fn mod_key(k: &str) -> String {
    if cfg!(target_os = "macos") { format!("⌘{k}") } else { format!("Ctrl {k}") }
}

/// A scrolling page with the centered column (`.main`, 760 px; wide 1080).
pub fn page(id: &'static str, wide: bool, column: Div) -> Stateful<Div> {
    div().id(id).flex_1().min_h(px(0.0)).overflow_y_scroll().child(
        div().w_full().flex().justify_center().child(
            column
                .w_full()
                .max_w(px(if wide { 1080.0 } else { 760.0 }))
                .px(px(24.0))
                .pt(px(32.0))
                .pb(px(64.0))
                .flex()
                .flex_col()
                .gap(px(24.0)),
        ),
    )
}

/// `.page-head`: the title and the screen's actions.
pub fn page_head(title: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(16.0))
        .child(ui::title(title, p).flex_1())
}

impl Render for InzaApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let content: AnyElement = match self.screen {
            Screen::Decks => self.render_decks(&p, cx).into_any_element(),
            Screen::Study => self.render_study(&p, window, cx),
            Screen::Import => self.render_import(&p, cx).into_any_element(),
            Screen::Browse => self.render_browse(&p, window, cx).into_any_element(),
            Screen::Conflicts => self.render_conflicts(&p, cx).into_any_element(),
            Screen::Settings => self.render_settings(&p, cx).into_any_element(),
            Screen::Edit => self.render_edit(&p, cx).into_any_element(),
        };
        let mut root = div()
            .id("inza")
            .key_context("Inza")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| this.go(Screen::Settings, window, cx)))
            .on_action(cx.listener(|this, _: &ImportDeck, window, cx| {
                this.go(Screen::Import, window, cx);
                this.pick_package(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SyncNow, _, cx| this.sync_now(cx)))
            .on_action(cx.listener(|this, _: &ShowDecks, window, cx| this.go(Screen::Decks, window, cx)))
            .on_action(cx.listener(|this, _: &ShowBrowse, window, cx| this.go(Screen::Browse, window, cx)))
            .on_action(cx.listener(|this, _: &ShowConflicts, window, cx| this.go(Screen::Conflicts, window, cx)))
            .on_action(cx.listener(|this, _: &ToggleTheme, window, cx| this.toggle_theme(window, cx)))
            .on_action(cx.listener(|this, _: &TogglePalette, window, cx| {
                if this.palette.is_some() {
                    this.close_palette(window, cx)
                } else {
                    this.open_palette(window, cx)
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first().cloned() {
                    this.go(Screen::Import, window, cx);
                    this.prepare_package(path, window, cx);
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .text_color(p.ink)
            .font_family(FONT_UI)
            .child(self.topbar(&p, window, cx))
            .child(content);
        if let Some(pal) = self.palette_view(&p, cx) {
            root = root.child(pal);
        }
        root
    }
}

/// Image data for a shown card side, for the painter.
pub fn card_images(
    images: &mut ImageCache,
    store: &Store,
    shown: &inza_core::ShownCard,
) -> HashMap<String, Arc<RenderImage>> {
    images.for_card(store, &shown.card, &shown.media)
}
