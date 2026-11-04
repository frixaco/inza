//! The Inza window: a top bar (brand, screens, sync badge, search) over one
//! screen at a time, and the command palette.
//!
//! Screens are views in `screens/`; they share an [`AppState`]. A screen
//! moves to another one by dispatching [`Navigate`], which this root view
//! handles, so the screens do not know each other. Study, Browse, and
//! Import keep their state while the learner visits other screens: a
//! study session continues after editing its card, a search stays, and an
//! import preview waits.

use std::path::PathBuf;

use gpui_kit::*;

use crate::account::ThemeChoice;
use crate::format;
use crate::palette::{Command, PaletteEvent, PaletteView};
use crate::screens::browse::BrowseView;
use crate::screens::conflicts::ConflictsView;
use crate::screens::deck::DeckView;
use crate::screens::decks::DecksView;
use crate::screens::edit::{EditView, LeaveEdit};
use crate::screens::import::ImportView;
use crate::screens::settings::SettingsView;
use crate::screens::stats::StatsView;
use crate::screens::study::StudyView;
use crate::state::AppState;
use crate::sync::SyncErrorKind;
use crate::theme::{AppTheme, FONT_UI, Palette};
use crate::ui::{self, Badge, Btn, Size};

actions!(
    inza,
    [
        Quit,
        OpenSettings,
        /// Choose a package in the file dialog.
        ImportDeck,
        SyncNow,
        ShowDecks,
        ShowBrowse,
        ShowStats,
        ShowConflicts,
        ToggleTheme,
        TogglePalette,
        /// Esc: leave a field, else leave the screen.
        Back,
        /// Tab and ⇧Tab: the next or previous button.
        FocusNext,
        FocusPrevious,
    ]
);

/// A screen and what it opens with.
#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    Decks,
    /// A new session: one deck, or all.
    Study(Option<String>),
    /// The import screen; with a path, the preview of that package.
    Import(Option<PathBuf>),
    Browse(Option<String>),
    Stats(Option<String>),
    Conflicts,
    Settings,
    /// The editor of a note (its key).
    Edit(String),
    /// A deck's options.
    Deck(String),
}

/// Opens a screen.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = inza, no_json)]
pub struct Navigate(pub Route);

/// The kinds of screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Decks,
    Study,
    Import,
    Browse,
    Stats,
    Conflicts,
    Settings,
    Edit,
    Deck,
}

/// The top bar's entries, in order.
const TABS: [(Screen, &str); 6] = [
    (Screen::Decks, "Decks"),
    (Screen::Browse, "Browse"),
    (Screen::Stats, "Stats"),
    (Screen::Import, "Import"),
    (Screen::Conflicts, "Sync issues"),
    (Screen::Settings, "Settings"),
];

impl Screen {
    /// The top bar entry a screen belongs to.
    fn tab(self) -> Screen {
        match self {
            Screen::Study | Screen::Deck => Screen::Decks,
            Screen::Edit => Screen::Browse,
            s => s,
        }
    }

    /// What a top bar entry opens.
    fn route(self) -> Route {
        match self {
            Screen::Browse => Route::Browse(None),
            Screen::Stats => Route::Stats(None),
            Screen::Import => Route::Import(None),
            Screen::Conflicts => Route::Conflicts,
            Screen::Settings => Route::Settings,
            _ => Route::Decks,
        }
    }
}

/// The screen on show.
#[derive(Clone)]
struct Page {
    screen: Screen,
    view: AnyView,
    focus: FocusHandle,
}

impl Page {
    fn new<V: Render + Focusable>(screen: Screen, view: Entity<V>, cx: &App) -> Page {
        Page {
            screen,
            focus: view.focus_handle(cx),
            view: view.into(),
        }
    }

    /// The view, if it is a `V`.
    fn get<V: 'static>(&self) -> Option<Entity<V>> {
        self.view.clone().downcast::<V>().ok()
    }
}

pub struct InzaApp {
    state: Entity<AppState>,
    page: Page,
    study: Option<Entity<StudyView>>,
    browse: Entity<BrowseView>,
    import: Entity<ImportView>,
    /// Where the note editor returns to, and its close request.
    edit_return: Option<(Page, Subscription)>,
    palette: Option<(Entity<PaletteView>, Subscription)>,
    focus: FocusHandle,
    /// A mouse press on the top bar that may become a window drag.
    drag_window: bool,
    _subs: Vec<Subscription>,
}

impl InzaApp {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let browse = cx.new(|cx| BrowseView::new(state.clone(), window, cx));
        let import = cx.new(|cx| ImportView::new(state.clone(), cx));
        let decks = cx.new(|cx| DecksView::new(state.clone(), cx));
        let subs = vec![
            cx.observe_in(&state, window, |this, _, window, cx| {
                this.apply_theme(window, cx);
                cx.notify();
            }),
            cx.observe_window_appearance(window, |this, window, cx| this.apply_theme(window, cx)),
            cx.observe_window_activation(window, |this, window, cx| {
                // SYNC §8.7, §8.8: sync on return to the foreground, and
                // send pending changes when the app goes to the background.
                if window.is_window_active() || this.state.read(cx).overview.unacked > 0 {
                    this.state.update(cx, |s, cx| s.sync_now(cx));
                }
            }),
        ];
        let mut app = InzaApp {
            state,
            page: Page::new(Screen::Decks, decks, cx),
            study: None,
            browse,
            import,
            edit_return: None,
            palette: None,
            focus: cx.focus_handle(),
            drag_window: false,
            _subs: subs,
        };
        app.apply_theme(window, cx);
        app.page.focus.focus(window, cx);
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            this.update(cx, |a, cx| a.may_leave(cx)).unwrap_or(true)
        });
        app
    }

    /// The screen on show, for tests.
    #[cfg(test)]
    pub fn showing(&self) -> Screen {
        self.page.screen
    }

    /// The screen on show as `V`, for tests and the bench.
    #[cfg(any(test, feature = "screenshot"))]
    pub fn page<V: 'static>(&self) -> Option<Entity<V>> {
        self.page.get()
    }

    /// The study screen, if a session was started (tests and screenshots).
    #[cfg(any(test, feature = "screenshot"))]
    pub fn study(&self) -> Option<&Entity<StudyView>> {
        self.study.as_ref()
    }

    // ---- theme ----

    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let choice = state.account().cfg.theme;
        let dark = state.dark_for_run
            || match choice {
                ThemeChoice::Light => false,
                ThemeChoice::Dark => true,
                ThemeChoice::System => matches!(
                    window.appearance(),
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                ),
            };
        if cx.try_global::<AppTheme>().is_none_or(|t| t.dark != dark) {
            AppTheme::set(dark, cx);
        }
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = if AppTheme::palette(cx).dark {
            ThemeChoice::Light
        } else {
            ThemeChoice::Dark
        };
        // A failed save keeps the theme for this run.
        self.state.update(cx, |s, cx| s.set_theme(choice, cx)).ok();
        self.apply_theme(window, cx);
    }

    // ---- navigation ----

    pub fn navigate(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        if !self.may_leave(cx) {
            return;
        }
        let state = self.state.clone();
        let page = match route {
            Route::Decks => Page::new(Screen::Decks, cx.new(|cx| DecksView::new(state, cx)), cx),
            Route::Study(deck) => {
                let study = cx.new(|cx| StudyView::new(state, deck, window, cx));
                self.study = Some(study.clone());
                Page::new(Screen::Study, study, cx)
            }
            Route::Import(path) => {
                if let Some(path) = path {
                    self.import.update(cx, |v, cx| v.prepare(path, window, cx));
                }
                Page::new(Screen::Import, self.import.clone(), cx)
            }
            Route::Browse(deck) => {
                self.browse.update(cx, |v, _| v.set_deck(deck));
                Page::new(Screen::Browse, self.browse.clone(), cx)
            }
            Route::Stats(deck) => Page::new(
                Screen::Stats,
                cx.new(|cx| StatsView::new(state, deck, cx)),
                cx,
            ),
            Route::Conflicts => Page::new(
                Screen::Conflicts,
                cx.new(|cx| ConflictsView::new(state, cx)),
                cx,
            ),
            Route::Settings => Page::new(
                Screen::Settings,
                cx.new(|cx| SettingsView::new(state, window, cx)),
                cx,
            ),
            Route::Edit(key) => {
                let edit = cx.new(|cx| EditView::new(state, &key, window, cx));
                let leave = cx.subscribe_in(&edit, window, |this, _, _: &LeaveEdit, window, cx| {
                    this.leave_edit(window, cx)
                });
                // From the editor (the palette), the editor's origin stays.
                let back = match self.edit_return.take() {
                    Some((page, _)) => page,
                    None => self.page.clone(),
                };
                self.show(Page::new(Screen::Edit, edit, cx), window, cx);
                self.edit_return = Some((back, leave));
                return;
            }
            Route::Deck(id) => Page::new(
                Screen::Deck,
                cx.new(|cx| DeckView::new(state, &id, window, cx)),
                cx,
            ),
        };
        self.show(page, window, cx);
    }

    fn show(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let leaving_study = self.page.screen == Screen::Study
            && !matches!(page.screen, Screen::Study | Screen::Edit);
        if leaving_study {
            self.state.read(cx).stop_audio();
        }
        if page.screen != Screen::Edit {
            self.edit_return = None;
        }
        self.page = page;
        match self.page.screen {
            Screen::Browse => self.browse.update(cx, |b, cx| b.activate(window, cx)),
            Screen::Decks => {
                self.state.update(cx, |s, cx| s.reload_if_stale(cx));
                self.focus_page(window, cx);
            }
            _ => self.focus_page(window, cx),
        }
        cx.notify();
    }

    /// Gives the focus to the screen; a study card with a typed answer
    /// takes it in its field.
    fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page.get::<StudyView>() {
            Some(s) => s.update(cx, |s, cx| s.focus_card(window, cx)),
            None => self.page.focus.focus(window, cx),
        }
    }

    /// GPUI orders tab stops by paint order and starts from the focused
    /// element. The screen's container holds the focus between controls,
    /// so Tab went to its controls before the top bar. With the focus on
    /// a container, Tab starts at the window's first stop (the top bar,
    /// as on web) and ⇧Tab at its last.
    fn leave_container(&self, window: &mut Window, cx: &mut App) {
        if self.page.focus.is_focused(window) || self.focus.is_focused(window) {
            window.blur(cx);
        }
    }

    /// Esc: a focused field lets go of the focus; else the screen closes.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page_focus = self.page.focus.clone();
        if !page_focus.is_focused(window) && page_focus.contains_focused(window, cx) {
            page_focus.focus(window, cx);
            return;
        }
        if let Some(edit) = self.page.get::<EditView>() {
            if edit.update(cx, |e, cx| e.confirm_leave(cx)) {
                self.leave_edit(window, cx);
            }
        } else if self.page.screen != Screen::Decks {
            self.navigate(Route::Decks, window, cx);
        }
    }

    /// Whether the screen may close: the note editor with unsaved edits
    /// warns on the first way out (Esc, a screen key, a tab, the palette,
    /// ⌘Q, closing the window) and lets go on the next.
    fn may_leave(&mut self, cx: &mut Context<Self>) -> bool {
        match self.page.get::<EditView>() {
            Some(edit) => edit.update(cx, |e, cx| e.confirm_leave(cx)),
            None => true,
        }
    }

    /// Back from the note editor to where it opened, showing the saved
    /// note.
    pub fn leave_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((page, _)) = self.edit_return.take() else {
            return self.navigate(Route::Decks, window, cx);
        };
        self.show(page.clone(), window, cx);
        // After `show`, so the card can put the focus in its typed field.
        match page.screen {
            Screen::Study => {
                if let Some(s) = page.get::<StudyView>() {
                    s.update(cx, |s, cx| s.refresh_card(window, cx));
                }
            }
            // The list had the focus when the editor opened.
            Screen::Browse => self.browse.update(cx, |b, cx| b.focus_list(window, cx)),
            _ => {}
        }
    }

    // ---- palette ----

    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            return self.close_palette(window, cx);
        }
        let commands = self.commands(cx);
        let palette = cx.new(|cx| PaletteView::new(commands, window, cx));
        let sub = cx.subscribe_in(
            &palette,
            window,
            |this, _, ev: &PaletteEvent, window, cx| {
                let action = match ev {
                    PaletteEvent::Run(action) => Some(action.boxed_clone()),
                    PaletteEvent::Dismiss => None,
                };
                this.close_palette(window, cx);
                if let Some(action) = action {
                    window.dispatch_action(action, cx);
                }
            },
        );
        self.palette = Some((palette, sub));
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.focus_page(window, cx);
        cx.notify();
    }

    /// Everything the palette offers here: the current screen's actions,
    /// then the decks, then the app.
    fn commands(&self, cx: &App) -> Vec<Command> {
        let mut out = self
            .page
            .get::<StudyView>()
            .map_or_else(Vec::new, |s| s.read(cx).commands());
        let state = self.state.read(cx);
        for d in &state.overview.decks {
            out.push(Command::new(
                "Study",
                d.deck.title.clone(),
                format!("{} left", format::number(d.left())),
                Navigate(Route::Study(Some(d.deck.id.clone()))),
            ));
        }
        for d in &state.overview.decks {
            let c = d.counts;
            out.push(Command::new(
                "Browse",
                d.deck.title.clone(),
                format!("{} · {} · {}", c.new, c.learning, c.review),
                Navigate(Route::Browse(Some(d.deck.id.clone()))),
            ));
        }
        for d in &state.overview.decks {
            out.push(Command::new(
                "Options",
                d.deck.title.clone(),
                "",
                Navigate(Route::Deck(d.deck.id.clone())),
            ));
        }
        let theme = if AppTheme::palette(cx).dark {
            "to light theme"
        } else {
            "to dark theme"
        };
        out.extend([
            Command::new("Study", "all decks", "", Navigate(Route::Study(None))),
            Command::new("Import", "deck package…", "", ImportDeck),
            Command::new("Open", "stats", "", ShowStats),
            Command::new("Open", "browse", "", ShowBrowse),
            Command::new("Open", "sync issues", "", ShowConflicts),
            Command::new("Open", "settings", "", OpenSettings),
            Command::new("Open", "decks", "", ShowDecks),
            Command::new("Sync", "now", "", SyncNow),
            Command::new("Switch", theme, "", ToggleTheme),
        ]);
        out
    }

    // ---- top bar ----

    fn topbar(&self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The editor belongs to the screen it opened from.
        let current = match (&self.edit_return, self.page.screen) {
            (Some((from, _)), Screen::Edit) => from.screen.tab(),
            (_, screen) => screen.tab(),
        };
        let issues = self.state.read(cx).overview.open_issues;
        // In a narrow window the tabs scroll sideways under the brand and
        // the end of the bar, as on web.
        let mut nav = div()
            .id("nav")
            .debug_selector(|| "nav".into())
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .overflow_x_scroll()
            // Room for a tab's focus ring, which the scroll clips; the
            // negative margin keeps the tabs in place.
            .p(px(5.0))
            .mx(px(-5.0))
            .gap(px(2.0));
        for (tab, label) in TABS {
            let route = tab.route();
            let mut b = ui::button(
                SharedString::from(format!("nav-{label}")),
                label,
                Btn::Ghost,
                Size::Sm,
                p,
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.navigate(route.clone(), window, cx)),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            // The open sync issues (SYNC §8.5), so a conflict that a sync
            // brought is not missed.
            if tab == Screen::Conflicts && issues > 0 {
                b = b.gap(px(6.0)).child(ui::badge_led(
                    format::number(issues as u32),
                    Badge::Warn,
                    false,
                    p,
                ));
            }
            if tab == current {
                b = b.bg(p.hover).text_color(p.ink);
            }
            nav = nav.child(div().flex_none().child(b));
        }
        // The window title bar is transparent, so this bar is the title
        // bar: it moves the window and leaves room for the traffic lights.
        let left = if cfg!(target_os = "macos") && !window.is_fullscreen() {
            104.0
        } else {
            24.0
        };
        div()
            .id("topbar")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .h(px(60.0))
            .pl(px(left))
            .pr(px(24.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, _| {
                    if e.click_count == 2 {
                        window.titlebar_double_click();
                    } else {
                        this.drag_window = true;
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drag_window = false),
            )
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
                    .flex_none()
                    .items_center()
                    .gap(px(10.0))
                    .mr(px(12.0))
                    .cursor_pointer()
                    .child(div().size(px(10.0)).rounded(px(3.0)).bg(p.orange))
                    .child(ui::text("Inza", 16.0, 16.0, FontWeight::SEMIBOLD, p.ink))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.navigate(Route::Decks, window, cx)),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            )
            .child(nav)
            .child(
                div()
                    .id("topbar-end")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.0))
                    .child(self.sync_badge(p, cx))
                    .child(ui::hint_side(
                        ui::button("search", "Search", Btn::Ghost, Size::Sm, p).on_click(
                            cx.listener(|this, _, window, cx| this.toggle_palette(window, cx)),
                        ),
                        mod_key("K"),
                        p,
                    )),
            )
    }

    fn sync_badge(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let (label, kind) = sync_badge(self.state.read(cx));
        div()
            .id("sync-badge")
            .cursor_pointer()
            .child(ui::badge(label, kind, p))
            .on_click(cx.listener(|this, _, window, cx| this.navigate(Route::Settings, window, cx)))
    }
}

/// The top bar's sync badge: its text and tone.
pub fn sync_badge(state: &AppState) -> (&'static str, Badge) {
    let s = &state.sync_status;
    if !state.signed_in() {
        ("Not signed in", Badge::Neutral)
    } else if s.syncing {
        ("Syncing…", Badge::Neutral)
    } else if let Some(e) = &s.error {
        match e.kind {
            SyncErrorKind::Offline => ("Offline", Badge::Warn),
            _ => ("Not synced", Badge::Learn),
        }
    } else if state.overview.unacked > 0 {
        ("Not synced", Badge::Warn)
    } else {
        ("Synced", Badge::Neutral)
    }
}

/// `⌘K` on macOS, `Ctrl K` elsewhere.
pub fn mod_key(k: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{k}")
    } else {
        format!("Ctrl {k}")
    }
}

impl Render for InzaApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        // Images the cache dropped: free their textures (an image still on
        // screen uploads again when it paints).
        let evicted = self
            .state
            .update(cx, |s, _| std::mem::take(&mut s.images.evicted));
        for img in evicted {
            cx.drop_image(img, Some(window));
        }
        let mut root =
            div()
                .id("inza")
                .key_context("Inza")
                .track_focus(&self.focus)
                .on_action(cx.listener(|this, _: &Quit, _, cx| {
                    if this.may_leave(cx) {
                        cx.quit();
                    }
                }))
                .on_action(cx.listener(|this, Navigate(route): &Navigate, window, cx| {
                    this.navigate(route.clone(), window, cx)
                }))
                .on_action(cx.listener(|this, _: &Back, window, cx| this.back(window, cx)))
                .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                    this.navigate(Route::Settings, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ImportDeck, window, cx| {
                    this.navigate(Route::Import(None), window, cx);
                    this.import.update(cx, |v, cx| v.pick(window, cx));
                }))
                .on_action(cx.listener(|this, _: &SyncNow, _, cx| {
                    this.state.update(cx, |s, cx| s.sync_now(cx))
                }))
                .on_action(cx.listener(|this, _: &ShowDecks, window, cx| {
                    this.navigate(Route::Decks, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ShowBrowse, window, cx| {
                    this.navigate(Route::Browse(None), window, cx)
                }))
                .on_action(cx.listener(|this, _: &ShowStats, window, cx| {
                    this.navigate(Route::Stats(None), window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                    this.leave_container(window, cx);
                    window.focus_next(cx)
                }))
                .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| {
                    this.leave_container(window, cx);
                    window.focus_prev(cx)
                }))
                .on_action(cx.listener(|this, _: &ShowConflicts, window, cx| {
                    this.navigate(Route::Conflicts, window, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &ToggleTheme, window, cx| this.toggle_theme(window, cx)),
                )
                .on_action(cx.listener(|this, _: &TogglePalette, window, cx| {
                    this.toggle_palette(window, cx)
                }))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    if let Some(path) = paths.paths().first().cloned() {
                        this.navigate(Route::Import(Some(path)), window, cx);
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
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .flex()
                        .flex_col()
                        .child(self.page.view.clone()),
                );
        if let Some((palette, _)) = &self.palette {
            root = root.child(palette.clone());
        }
        root
    }
}
