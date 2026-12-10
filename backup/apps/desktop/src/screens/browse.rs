//! Browse: search note text, filter by state (tabs with counts) and deck.
//! The selected card shows on the right; ↑ ↓ move, ← → change the tab
//! (design system B.4), ↵ or a double click opens the note editor, S
//! suspends or unsuspends. Space or the check box marks cards for the
//! actions on many cards: suspend, set due date, reposition, forget.
//! Archived cards show only in their tab, with no actions.
//!
//! The list holds pages of the search, not every match: a collection can
//! have hundreds of thousands of cards. A page loads when the list first
//! draws one of its rows, and only the pages around the rows on screen
//! stay in memory. Each search also gives the count of every tab.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use inza_core::render::Side;
use inza_core::sched::{Due, DueDateSpec, Phase, RepositionSpec};
use inza_core::{
    CardRow, RecordStatus, SearchCounts, SearchPage, SearchQuery, ShownCard, StateFilter, Store,
};

use crate::app::{Navigate, Route};
use crate::card::{self, Ctx};
use crate::format;
use crate::lock;
use crate::state::{AppState, StateEvent};
use crate::theme::{AppTheme, FONT_MONO, Palette};
use crate::ui::{self, Badge, Btn, Size};

actions!(
    browse,
    [
        SelectPrevious,
        SelectNext,
        PreviousTab,
        NextTab,
        OpenNote,
        ToggleSuspend,
        ToggleMark
    ]
);

const ROW_HEIGHT: f32 = 44.0;

/// The check box column.
const CHECK_WIDTH: f32 = 36.0;

/// Rows per page of the search.
const PAGE_ROWS: u32 = 200;

/// Pages kept on each side of the last page loaded.
const PAGES_AROUND: u32 = 2;

/// Typing in the search searches when the keys pause this long: one
/// search per key would queue them.
const SEARCH_AFTER: std::time::Duration = std::time::Duration::from_millis(200);

/// The state tabs: the core's state filters.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    All,
    New,
    Learning,
    Review,
    Suspended,
    Archived,
}

const TABS: [(Tab, &str); 6] = [
    (Tab::All, "All"),
    (Tab::New, "New"),
    (Tab::Learning, "Learning"),
    (Tab::Review, "Review"),
    (Tab::Suspended, "Suspended"),
    (Tab::Archived, "Archived"),
];

impl Tab {
    fn filter(self) -> Option<StateFilter> {
        match self {
            Tab::All => None,
            Tab::New => Some(StateFilter::New),
            Tab::Learning => Some(StateFilter::Learning),
            Tab::Review => Some(StateFilter::Review),
            Tab::Suspended => Some(StateFilter::Suspended),
            Tab::Archived => Some(StateFilter::Archived),
        }
    }

    fn count(self, c: &SearchCounts) -> u32 {
        match self {
            Tab::All => c.all,
            Tab::New => c.new,
            Tab::Learning => c.learning,
            Tab::Review => c.review,
            Tab::Suspended => c.suspended,
            Tab::Archived => c.archived,
        }
    }
}

/// The loaded part of a search.
#[derive(Default)]
struct Results {
    /// Rows in the list.
    total: usize,
    counts: SearchCounts,
    /// Pages by number.
    pages: HashMap<u32, Vec<CardRow>>,
}

impl Results {
    fn row(&self, index: usize) -> Option<&CardRow> {
        let page = self.pages.get(&page_of(index))?;
        page.get(index % PAGE_ROWS as usize)
    }

    /// Takes a page of the search, and drops the pages far from it. The
    /// first page stays: the list measures its first row on every layout.
    fn insert(&mut self, number: u32, page: SearchPage) {
        self.total = page.total as usize;
        self.counts = page.counts;
        self.pages.insert(number, page.rows);
        self.pages
            .retain(|&n, _| n == 0 || n.abs_diff(number) <= PAGES_AROUND);
    }
}

fn page_of(index: usize) -> u32 {
    (index / PAGE_ROWS as usize) as u32
}

/// A form of the actions on marked cards.
#[derive(Clone, Copy, PartialEq)]
enum FormKind {
    Due,
    Position,
    Forget,
}

/// The open form: two numbers (due in at least and at most days, or
/// start and step) and two check boxes.
struct ActionForm {
    kind: FormKind,
    first: Entity<InputState>,
    second: Entity<InputState>,
    checks: [bool; 2],
}

/// A page read in progress.
struct Loading {
    /// True: the page starts a new set of results (a new search, or the
    /// same one read again after a change).
    fresh: bool,
    _task: Task<()>,
}

pub struct BrowseView {
    state: Entity<AppState>,
    focus: FocusHandle,
    input: Entity<InputState>,
    deck: Option<String>,
    /// The deck select is open.
    deck_menu: bool,
    tab: Tab,
    /// The search the results are for, without paging.
    query: Option<SearchQuery>,
    results: Results,
    loading: Option<Loading>,
    /// The rows the list drew last.
    visible: Range<usize>,
    /// The selected index, and its row once its page is here.
    selected: Option<(usize, Option<CardRow>)>,
    preview: Option<(ShownCard, HashMap<String, Arc<RenderImage>>)>,
    /// Cards marked for an action, by ID: (new, suspended).
    marked: BTreeMap<String, (bool, bool)>,
    form: Option<ActionForm>,
    /// Why the last action on the marked cards failed.
    action_error: Option<String>,
    scroll: UniformListScrollHandle,
    error: Option<String>,
    search_soon: Task<()>,
    /// Marking every card, or an action on the marked cards, while it
    /// runs.
    acting: Option<Task<()>>,
    _subs: [Subscription; 2],
}

impl BrowseView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search note text"));
        let subs = [
            cx.subscribe_in(
                &input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => this.search_soon(cx),
                    // ↵ in the search goes to the list.
                    InputEvent::PressEnter { .. } => {
                        this.focus.focus(window, cx);
                        if this.selected.is_none() {
                            this.select(0, cx);
                        }
                    }
                    _ => {}
                },
            ),
            cx.subscribe(&state, |this, _, ev: &StateEvent, cx| match ev {
                StateEvent::Synced => this.search(cx),
                StateEvent::ImagesReady => this.refresh_preview_images(cx),
                StateEvent::MediaFetched => {}
            }),
        ];
        BrowseView {
            state,
            focus: cx.focus_handle(),
            input,
            deck: None,
            deck_menu: false,
            tab: Tab::All,
            query: None,
            results: Results::default(),
            loading: None,
            visible: 0..0,
            selected: None,
            preview: None,
            marked: BTreeMap::new(),
            form: None,
            action_error: None,
            scroll: UniformListScrollHandle::new(),
            error: None,
            search_soon: Task::ready(()),
            acting: None,
            _subs: subs,
        }
    }

    #[cfg(test)]
    pub fn marked_count(&self) -> usize {
        self.marked.len()
    }

    #[cfg(test)]
    pub fn selected_index(&self) -> Option<usize> {
        self.selected.as_ref().map(|(i, _)| *i)
    }

    #[cfg(test)]
    pub fn selected_card(&self) -> Option<&str> {
        self.selected_row().map(|r| r.card_id.as_str())
    }

    /// Rows in the list (the search, deck, and tab).
    #[cfg(any(test, feature = "screenshot"))]
    pub fn shown_count(&self) -> usize {
        self.results.total
    }

    /// Rows of the list in memory.
    #[cfg(any(test, feature = "screenshot"))]
    pub fn loaded_rows(&self) -> usize {
        self.results.pages.values().map(Vec::len).sum()
    }

    #[cfg(test)]
    pub fn tab_name(&self) -> &'static str {
        TABS.iter()
            .find(|(t, _)| *t == self.tab)
            .map_or("", |(_, n)| n)
    }

    /// The two number fields of the open action form.
    #[cfg(test)]
    pub fn form_inputs(&self) -> [Entity<InputState>; 2] {
        let f = self.form.as_ref().expect("an open form");
        [f.first.clone(), f.second.clone()]
    }

    #[cfg(any(test, feature = "screenshot"))]
    pub fn search_input(&self) -> Entity<InputState> {
        self.input.clone()
    }

    /// Scrolls the list to a row (the bench).
    #[cfg(feature = "screenshot")]
    pub fn scroll_to(&mut self, row: usize, cx: &mut Context<Self>) {
        let row = row.min(self.results.total.saturating_sub(1));
        self.scroll.scroll_to_item(row, ScrollStrategy::Top);
        cx.notify();
    }

    /// Marks the first two rows and opens the due date form (the shots).
    #[cfg(feature = "screenshot")]
    pub fn mark_two(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_mark(0, cx);
        self.toggle_mark(1, cx);
        self.open_form(FormKind::Due, window, cx);
    }

    /// ↓ (the bench).
    #[cfg(feature = "screenshot")]
    pub fn select_next(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.step(1, cx);
    }

    /// Opened: the search has the focus, the list is fresh.
    pub fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search(cx);
        self.input.update(cx, |i, cx| i.focus(window, cx));
    }

    pub fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// The deck the list shows; [`activate`](Self::activate) or
    /// [`search`](Self::search) reads it, so opening Browse on a deck
    /// searches once, not twice.
    pub fn set_deck(&mut self, deck: Option<String>) {
        self.deck = deck;
    }

    /// Searches when the typing pauses ([`SEARCH_AFTER`]).
    fn search_soon(&mut self, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(SEARCH_AFTER);
        self.search_soon = cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| this.search(cx)).ok();
        });
    }

    fn current_query(&self, cx: &App) -> SearchQuery {
        let text = self.input.read(cx).value().trim().to_string();
        SearchQuery {
            deck: self.deck.clone(),
            text: (!text.is_empty()).then_some(text),
            state: self.tab.filter(),
            ..SearchQuery::default()
        }
    }

    /// Searches again. A new search starts at the top; the same one (after
    /// a change, or when Browse opens again) stays where the list is and
    /// keeps the selected card if it is still there.
    pub fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.current_query(cx);
        let page = if self.query.as_ref() == Some(&query) {
            self.selected
                .as_ref()
                .map_or(page_of(self.visible.start), |(i, _)| page_of(*i))
        } else {
            self.query = Some(query);
            self.selected = None;
            self.preview = None;
            // A new search or tab starts with nothing marked.
            self.marked.clear();
            self.form = None;
            self.action_error = None;
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            0
        };
        self.load(page, true, cx);
    }

    /// Reads a page off the main thread; a fresh one replaces every page
    /// when it arrives. A newer read replaces one that has not finished.
    fn load(&mut self, page: u32, fresh: bool, cx: &mut Context<Self>) {
        let Some(query) = self.query.clone() else {
            return;
        };
        let q = SearchQuery {
            offset: page * PAGE_ROWS,
            limit: PAGE_ROWS,
            ..query
        };
        let store = self.state.read(cx).store_handle();
        let read = cx
            .background_executor()
            .spawn(async move { lock(&store).search(&q) });
        let task = cx.spawn(async move |this, cx| {
            let r = read.await;
            this.update(cx, |this, cx| this.loaded(page, r, cx)).ok();
        });
        self.loading = Some(Loading { fresh, _task: task });
    }

    fn loaded(&mut self, number: u32, r: inza_core::Result<SearchPage>, cx: &mut Context<Self>) {
        let fresh = self.loading.take().is_some_and(|l| l.fresh);
        match r {
            Ok(page) => {
                if fresh {
                    self.results = Results::default();
                }
                self.results.insert(number, page);
                self.error = None;
            }
            Err(e) => self.error = Some(self.state.read(cx).problem("search the cards", &e)),
        }
        self.reselect(fresh, cx);
        cx.notify();
    }

    /// After a page arrived: a selected row whose page it is shows its
    /// card; after a fresh read the selection follows its card, or goes
    /// when the card is not in the pages read.
    fn reselect(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let Some((index, row)) = &self.selected else {
            return;
        };
        let index = *index;
        let at = match row.as_ref().map(|r| r.card_id.clone()) {
            None => Some(index),
            Some(_) if !fresh => return,
            Some(id) => match self.results.row(index) {
                Some(r) if r.card_id == id => Some(index),
                _ => self.results.pages.iter().find_map(|(n, rows)| {
                    let k = rows.iter().position(|r| r.card_id == id)?;
                    Some(*n as usize * PAGE_ROWS as usize + k)
                }),
            },
        };
        match at {
            Some(i) => self.show_selected(i, cx),
            None => {
                self.selected = None;
                self.preview = None;
            }
        }
    }

    /// The list draws these rows: their pages load if they are not here.
    fn rows_drawn(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.visible = range.clone();
        if self.loading.is_some() || range.is_empty() {
            return;
        }
        let missing = [range.start, range.end - 1]
            .into_iter()
            .map(page_of)
            .find(|p| !self.results.pages.contains_key(p));
        if let Some(page) = missing {
            self.load(page, false, cx);
        }
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.search(cx);
        cx.notify();
    }

    /// ← and →: the tab before or after, stopping at the ends.
    fn step_tab(&mut self, by: isize, cx: &mut Context<Self>) {
        let at = TABS.iter().position(|(t, _)| *t == self.tab).unwrap_or(0);
        let next = (at as isize + by).clamp(0, TABS.len() as isize - 1) as usize;
        if next != at {
            self.set_tab(TABS[next].0, cx);
        }
    }

    fn selected_row(&self) -> Option<&CardRow> {
        self.selected.as_ref().and_then(|(_, r)| r.as_ref())
    }

    /// Selects a row and scrolls to it.
    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.results.total {
            return;
        }
        self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        self.show_selected(index, cx);
    }

    /// Marks a row selected and shows its card; a row whose page is not
    /// here yet shows when the page arrives.
    fn show_selected(&mut self, index: usize, cx: &mut Context<Self>) {
        let row = self.results.row(index).cloned();
        if let Some(row) = &row {
            self.preview = self.state.update(cx, |state, cx| {
                let shown = state.store().show_card(&row.card_id, Side::Back).ok()?;
                let images = state.card_images(&shown, cx);
                Some((shown, images))
            });
        }
        self.selected = Some((index, row));
        cx.notify();
    }

    /// Images of the preview that were decoded since it showed.
    fn refresh_preview_images(&mut self, cx: &mut Context<Self>) {
        if let Some((shown, images)) = &mut self.preview {
            *images = self.state.update(cx, |s, cx| s.card_images(shown, cx));
            cx.notify();
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.results.total;
        if n == 0 {
            return;
        }
        let next = match &self.selected {
            None => 0,
            Some((i, _)) => (*i as isize + by).clamp(0, n as isize - 1) as usize,
        };
        self.select(next, cx);
    }

    fn open_note(&mut self, _: &OpenNote, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = self.selected_row() {
            window.dispatch_action(Box::new(Navigate(Route::Edit(r.note_key.clone()))), cx);
        }
    }

    fn toggle_suspend(&mut self, _: &ToggleSuspend, _: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self
            .selected_row()
            .filter(|r| r.status == RecordStatus::Live)
        else {
            return;
        };
        let (id, suspend) = (r.card_id.clone(), !r.suspended);
        let done = self.state.read(cx).store().suspend(&[id], suspend);
        match done {
            Ok(()) => {
                self.state.update(cx, |s, cx| s.changed(cx));
                self.search(cx);
            }
            Err(e) => {
                self.error = Some(self.state.read(cx).problem("change the card", &e));
                cx.notify();
            }
        }
    }

    /// Marks a live card for an action, or takes its mark away.
    fn toggle_mark(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(r) = self.results.row(index) else {
            return;
        };
        if r.status != RecordStatus::Live {
            return;
        }
        if self.marked.remove(&r.card_id).is_none() {
            let mark = (r.phase == Phase::New, r.suspended);
            self.marked.insert(r.card_id.clone(), mark);
        }
        cx.notify();
    }

    /// The header's check box: marks every card of the search, or none.
    pub(crate) fn toggle_mark_all(&mut self, cx: &mut Context<Self>) {
        if self.acting.is_some() {
            return;
        }
        if self.marked.len() >= self.results.total {
            self.marked.clear();
            cx.notify();
            return;
        }
        let Some(query) = self.query.clone() else {
            return;
        };
        let q = SearchQuery {
            limit: self.results.total as u32,
            ..query
        };
        // Off the main thread: a search of every card takes a while.
        let store = self.state.read(cx).store_handle();
        let read = cx
            .background_executor()
            .spawn(async move { lock(&store).search(&q) });
        self.acting = Some(cx.spawn(async move |this, cx| {
            let r = read.await;
            this.update(cx, |this, cx| {
                this.acting = None;
                match r {
                    Ok(page) => {
                        this.marked = page
                            .rows
                            .into_iter()
                            .filter(|r| r.status == RecordStatus::Live)
                            .map(|r| (r.card_id, (r.phase == Phase::New, r.suspended)))
                            .collect()
                    }
                    Err(e) => {
                        this.error = Some(this.state.read(cx).problem("search the cards", &e))
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn open_form(&mut self, kind: FormKind, window: &mut Window, cx: &mut Context<Self>) {
        self.action_error = None;
        if self.form.as_ref().is_some_and(|f| f.kind == kind) {
            self.form = None;
        } else {
            let mut one = || cx.new(|cx| InputState::new(window, cx).default_value("1"));
            self.form = Some(ActionForm {
                kind,
                first: one(),
                second: one(),
                checks: [false; 2],
            });
        }
        cx.notify();
    }

    /// Runs an action on the marked cards off the main thread (thousands
    /// of cards take seconds); when it is done the marks go.
    pub(crate) fn run(
        &mut self,
        op: impl FnOnce(&mut Store, &[String]) -> inza_core::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.acting.is_some() {
            return;
        }
        let ids: Vec<String> = self.marked.keys().cloned().collect();
        let store = self.state.read(cx).store_handle();
        let write = cx
            .background_executor()
            .spawn(async move { op(&mut lock(&store), &ids) });
        self.acting = Some(cx.spawn(async move |this, cx| {
            let r = write.await;
            this.update(cx, |this, cx| {
                this.acting = None;
                match r {
                    Ok(()) => {
                        this.marked.clear();
                        this.form = None;
                        this.action_error = None;
                        this.state.update(cx, |s, cx| s.changed(cx));
                        this.search(cx);
                    }
                    Err(e) => {
                        this.action_error =
                            Some(this.state.read(cx).problem("change the cards", &e))
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn apply_form(&mut self, cx: &mut Context<Self>) {
        let Some(f) = &self.form else { return };
        let number = |i: &Entity<InputState>| i.read(cx).value().trim().parse::<u32>().ok();
        let (first, second, [check1, check2]) = (number(&f.first), number(&f.second), f.checks);
        match (f.kind, first, second) {
            (FormKind::Due, Some(a), Some(b)) => {
                let spec = DueDateSpec {
                    min_days: a.min(b),
                    max_days: a.max(b),
                    reset_interval: check1,
                };
                self.run(move |s, ids| s.set_due(ids, spec), cx)
            }
            (FormKind::Position, Some(start @ 1..), Some(step @ 1..)) => {
                let mut seed = [0u8; 8];
                getrandom::fill(&mut seed).ok();
                let spec = RepositionSpec {
                    start: start - 1,
                    step,
                    randomize: check1,
                    seed: u64::from_le_bytes(seed),
                    shift_existing: check2,
                };
                self.run(move |s, ids| s.reposition(ids, spec), cx)
            }
            (FormKind::Forget, ..) => self.run(move |s, ids| s.forget(ids, check1), cx),
            (FormKind::Due, ..) => {
                self.action_error = Some("Write the days as whole numbers, such as 0 or 7.".into());
                cx.notify();
            }
            (FormKind::Position, ..) => {
                self.action_error =
                    Some("Write the start and the step as whole numbers from 1.".into());
                cx.notify();
            }
        }
    }

    /// `.browse-actions`: the marked cards, the actions, and the open form.
    fn actions_panel(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let n = self.marked.len();
        let all_new = self.marked.values().all(|(new, _)| *new);
        let any_suspended = self.marked.values().any(|(_, s)| *s);
        let form_button =
            |id: &'static str, label: &'static str, kind: FormKind| {
                ui::button(id, label, Btn::Default, Size::Sm, p).on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| this.open_form(kind, window, cx),
                ))
            };
        let reposition = if all_new {
            form_button("reposition", "Reposition", FormKind::Position).into_any_element()
        } else {
            // Only new cards have a position.
            ui::button_disabled("reposition", "Reposition", Size::Sm, p).into_any_element()
        };
        let head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(ui::legend_ink(format!("{} selected", format::plural(n, "card")), p).flex_1())
            .child(
                ui::button(
                    "mark-suspend",
                    if any_suspended {
                        "Unsuspend"
                    } else {
                        "Suspend"
                    },
                    Btn::Default,
                    Size::Sm,
                    p,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.run(move |s, ids| s.suspend(ids, !any_suspended), cx)
                })),
            )
            .child(form_button("set-due", "Set due date", FormKind::Due))
            .child(reposition)
            .child(form_button("forget", "Forget", FormKind::Forget))
            .child(
                ui::button("clear", "Clear", Btn::Ghost, Size::Sm, p).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.marked.clear();
                        this.form = None;
                        this.action_error = None;
                        cx.notify();
                    },
                )),
            );
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .px(px(16.0))
            .py(px(10.0))
            .border_1()
            .border_color(p.line)
            .rounded(px(12.0))
            .bg(p.surface)
            .child(head);
        if let Some(f) = &self.form {
            let num = |i: &Entity<InputState>| div().w(px(56.0)).child(Input::new(i));
            let label = |s: &'static str| ui::small(s, p).text_color(p.ink);
            let check = |i: usize, label: &'static str| {
                let on = f.checks[i];
                div()
                    .id(("form-check", i))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .child(ui::checkbox(SharedString::from(format!("form-{i}")), on, p))
                    .child(ui::small(label, p).text_color(p.ink))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(f) = &mut this.form {
                            f.checks[i] = !on;
                        }
                        cx.notify();
                    }))
            };
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(12.0))
                .gap_y(px(8.0))
                .pt(px(12.0))
                .border_t_1()
                .border_color(p.line);
            let apply = match f.kind {
                FormKind::Due => {
                    row = row
                        .child(label("Due in"))
                        .child(num(&f.first))
                        .child(label("to"))
                        .child(num(&f.second))
                        .child(label("days (0 is today)"))
                        .child(check(0, "Also set the interval"));
                    "Set due date".to_string()
                }
                FormKind::Position => {
                    row = row
                        .child(label("Start at"))
                        .child(num(&f.first))
                        .child(label("step"))
                        .child(num(&f.second))
                        .child(check(0, "Randomize order"))
                        .child(check(1, "Shift other new cards"));
                    "Reposition".to_string()
                }
                FormKind::Forget => {
                    row = row
                        .child(label(
                            "The cards become new again. Their review history stays.",
                        ))
                        .child(check(0, "Also reset the review and lapse counts"));
                    format!("Forget {}", format::plural(n, "card"))
                }
            };
            panel = panel.child(
                row.child(
                    ui::button("apply", apply, Btn::Solid, Size::Sm, p)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.apply_form(cx))),
                ),
            );
        }
        panel.when_some(self.action_error.clone(), |d, e| {
            d.child(ui::error_text(e, p))
        })
    }

    fn row(&self, index: usize, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let hover = p.hover;
        let frame = div()
            .debug_selector(|| format!("row {index}"))
            .id(("row", index))
            .w_full()
            .flex()
            .items_center()
            .h(px(ROW_HEIGHT))
            .border_b_1()
            .border_color(p.line);
        // Its page is on the way.
        let Some(r) = self.results.row(index) else {
            return frame;
        };
        let o = &self.state.read(cx).overview;
        let live = r.status == RecordStatus::Live;
        let state = if !live {
            ui::badge("archived", Badge::Suspended, p)
        } else if r.suspended {
            ui::badge("suspended", Badge::Suspended, p)
        } else {
            match r.phase {
                Phase::New => ui::badge("new", Badge::New, p),
                Phase::Review => ui::badge("review", Badge::Review, p),
                _ => ui::badge("learning", Badge::Learn, p),
            }
        };
        let cell = |w: f32| {
            div()
                .w(px(w))
                .flex_none()
                .flex()
                .px(px(12.0))
                .overflow_hidden()
                .whitespace_nowrap()
        };
        let num =
            |s: String| ui::text(s, 13.0, 20.0, FontWeight::NORMAL, p.ink2).font_family(FONT_MONO);
        let empty = r.sort_field.is_empty();
        let mut name = div()
            .flex_1()
            .min_w(px(0.0))
            .px(px(12.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .flex()
            .gap(px(4.0))
            .child(ui::text(
                if empty {
                    r.note_key.clone()
                } else {
                    r.sort_field.clone()
                },
                14.0,
                20.0,
                FontWeight::NORMAL,
                if empty { p.ink3 } else { p.ink },
            ));
        if !r.variant.is_empty() {
            name = name.child(ui::meta(format!("· {}", r.variant), p));
        }
        let selected = self.selected.as_ref().is_some_and(|(i, _)| *i == index);
        let marked = self.marked.contains_key(&r.card_id);
        let check = (self.tab != Tab::Archived).then(|| {
            div().w(px(CHECK_WIDTH)).flex_none().pl(px(12.0)).child(
                ui::checkbox(SharedString::from(format!("mark {index}")), marked, p).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.toggle_mark(index, cx)
                    }),
                ),
            )
        });
        frame
            .cursor_pointer()
            .when(selected || marked, |d| d.bg(hover))
            .hover(move |s| s.bg(hover))
            .children(check)
            .child(name)
            .child(cell(150.0).child(ui::text(
                o.deck_title(&r.deck_id),
                14.0,
                20.0,
                FontWeight::NORMAL,
                p.ink2,
            )))
            .child(cell(120.0).child(state))
            .child(cell(90.0).child(num(due_text(r.due, format::now_ms()))))
            .child(cell(80.0).child(num(if r.interval_days > 0 {
                format::duration(r.interval_days as f64 * 86400.0)
            } else {
                "—".into()
            })))
            .child(cell(80.0).child(num(if r.lapses > 0 {
                format!("{} · {}L", r.reps, r.lapses)
            } else {
                r.reps.to_string()
            })))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.focus.focus(window, cx);
                this.select(index, cx);
                if ev.click_count() >= 2 {
                    this.open_note(&OpenNote, window, cx);
                }
            }))
    }

    /// The deck select, as on web: All decks, then the live decks.
    fn deck_select(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let decks: Vec<(String, String)> = self
            .state
            .read(cx)
            .overview
            .decks
            .iter()
            .map(|d| (d.deck.id.clone(), d.deck.title.clone()))
            .collect();
        let label = match &self.deck {
            None => "All decks".to_string(),
            Some(id) => decks
                .iter()
                .find(|(d, _)| d == id)
                .map_or_else(|| id.clone(), |(_, t)| t.clone()),
        };
        let options = std::iter::once((None, "All decks".to_string()))
            .chain(decks.into_iter().map(|(id, t)| (Some(id), t)))
            .map(|(id, title)| {
                let chosen = id == self.deck;
                let handler: ui::OnClick =
                    Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.deck_menu = false;
                        this.set_deck(id.clone());
                        this.search(cx);
                    }));
                (SharedString::from(title), chosen, handler)
            })
            .collect();
        ui::select(
            "deck",
            label,
            220.0,
            self.deck_menu,
            Rc::new(cx.listener(|this, open: &bool, _, cx| {
                this.deck_menu = *open;
                cx.notify();
            })),
            options,
            p,
        )
    }

    fn tabs(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let tabs = TABS
            .into_iter()
            .map(|(tab, label)| {
                let color = match tab {
                    Tab::All => p.ink2,
                    Tab::New => p.easy_ink,
                    Tab::Learning => p.again_ink,
                    Tab::Review => p.good_ink,
                    Tab::Suspended | Tab::Archived => p.ink3,
                };
                ui::Tab {
                    label: label.into(),
                    count: Some((format::number(tab.count(&self.results.counts)), color)),
                    selected: self.tab == tab,
                    on_click: Box::new(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.set_tab(tab, cx)),
                    ),
                }
            })
            .collect();
        ui::tabs("tab", tabs, p)
    }

    fn preview_panel(&self, p: &Palette) -> Option<Stateful<Div>> {
        let (shown, images) = self.preview.as_ref()?;
        let ctx = Ctx {
            images: images.clone(),
            ..Ctx::plain(*p, 300.0)
        };
        let note = shown.note_key.clone();
        let row = self.selected_row();
        let suspended = row.is_some_and(|r| r.suspended);
        let live = row.is_none_or(|r| r.status == RecordStatus::Live);
        let actions = div()
            .flex()
            .gap(px(8.0))
            .child(ui::hint_side(
                ui::button("edit-note", "Edit note", Btn::Default, Size::Sm, p).on_click(
                    move |_, window, cx| {
                        window.dispatch_action(Box::new(Navigate(Route::Edit(note.clone()))), cx)
                    },
                ),
                "↵",
                p,
            ))
            .when(live, |d| {
                d.child(ui::hint_side(
                    ui::button(
                        "suspend",
                        if suspended { "Unsuspend" } else { "Suspend" },
                        Btn::Ghost,
                        Size::Sm,
                        p,
                    )
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleSuspend), cx)),
                    "S",
                    p,
                ))
            });
        Some(
            div()
                .id("preview")
                .w(px(360.0))
                .flex_none()
                .h_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .pb(px(24.0))
                .child(card::chrome(
                    shown.deck_title.clone(),
                    &shown.card,
                    card::face(&shown.card, &ctx),
                    p,
                ))
                .child(actions),
        )
    }
}

/// The Due column: a new card's position, else when it is due.
fn due_text(due: Due, now_ms: i64) -> String {
    match due {
        Due::New { position } => format!("#{}", position + 1),
        Due::At { ms } if ms <= now_ms => "now".into(),
        Due::At { ms } => format!("in {}", format::duration((ms - now_ms) as f64 / 1000.0)),
        Due::Day { day } => format!("day {day}"),
    }
}

impl Focusable for BrowseView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BrowseView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let head = ui::page_head("Browse", &p);
        let deck_select = self.deck_select(&p, cx);
        let th = |s: &'static str, w: Option<f32>| {
            let d = ui::legend(s, &p).px(px(12.0)).py(px(8.0));
            match w {
                Some(w) => d.w(px(w)).flex_none(),
                None => d.flex_1().min_w(px(0.0)),
            }
        };
        let all_marked = self.results.total > 0 && self.marked.len() >= self.results.total;
        let check_all =
            (self.tab != Tab::Archived).then(|| {
                div()
                    .w(px(CHECK_WIDTH))
                    .flex_none()
                    .pl(px(12.0))
                    .flex()
                    .items_center()
                    .child(ui::checkbox("mark-all", all_marked, &p).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_mark_all(cx)),
                    ))
            });
        let header = div()
            .flex()
            .flex_none()
            .border_b_1()
            .border_color(p.line)
            .children(check_all)
            .child(th("Card", None))
            .child(th("Deck", Some(150.0)))
            .child(th("State", Some(120.0)))
            .child(th("Due", Some(90.0)))
            .child(th("Interval", Some(80.0)))
            .child(th("Reviews", Some(80.0)));
        let list: AnyElement = if self.results.total > 0 {
            uniform_list(
                "cards",
                self.results.total,
                cx.processor(move |this, range: Range<usize>, _, cx| {
                    this.rows_drawn(range.clone(), cx);
                    let p = AppTheme::palette(cx);
                    range.map(|i| this.row(i, &p, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .debug_selector(|| "cards".into())
            .flex_1()
            .into_any_element()
        } else if self.loading.is_none() && self.query.is_some() {
            div()
                .pt(px(16.0))
                .child(ui::body("No cards match.", &p))
                .into_any_element()
        } else {
            div().into_any_element()
        };
        let table = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .child(header)
            .child(list);
        let body = div()
            .flex()
            .flex_1()
            .min_h(px(0.0))
            .gap(px(24.0))
            .child(table)
            .children(self.preview_panel(&p));
        let col = div()
            .w_full()
            .max_w(px(1080.0))
            .h_full()
            .px(px(24.0))
            .pt(px(32.0))
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(head)
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Input::new(&self.input).h(px(44.0))),
                    )
                    .child(deck_select),
            )
            .child(self.tabs(&p, cx))
            .when(self.tab == Tab::Archived && self.results.total > 0, |d| {
                d.child(ui::small(
                    "Archived cards keep their schedule and history. Restore a card's note to study it again.",
                    &p,
                ))
            })
            .when(!self.marked.is_empty() && self.tab != Tab::Archived, |d| {
                d.child(self.actions_panel(&p, cx))
            })
            .when_some(self.error.clone(), |d, e| d.child(ui::error_notice(e, &p)));
        div()
            .key_context("Browse")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, _, cx| this.step_tab(-1, cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.step_tab(1, cx)))
            .on_action(cx.listener(Self::open_note))
            .on_action(cx.listener(Self::toggle_suspend))
            .on_action(cx.listener(|this, _: &ToggleMark, _, cx| {
                if let Some((i, _)) = this.selected {
                    this.toggle_mark(i, cx)
                }
            }))
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .justify_center()
            .child(col.child(body))
    }
}

#[cfg(test)]
mod tests {
    use inza_core::sched::Due;

    use super::due_text;

    #[test]
    fn due_reads_as_position_time_or_day() {
        let now = 1_000_000;
        assert_eq!(due_text(Due::New { position: 0 }, now), "#1");
        assert_eq!(due_text(Due::At { ms: now - 5 }, now), "now");
        assert_eq!(due_text(Due::At { ms: now + 600_000 }, now), "in 10m");
        assert_eq!(due_text(Due::Day { day: 20000 }, now), "day 20000");
    }
}
