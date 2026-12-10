//! Study: one card at a time. Space shows the answer, then 1–4 grade
//! (Again, Hard, Good, Easy; Space or ↵ is Good). Z or ⌘Z undoes, E edits
//! the note, R replays the audio. Bury and suspend are in the palette.
//! Autoplay follows the deck preset (DECK §11 Rendering).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use inza_core::render::{Side, TypedComparison};
use inza_core::sched::{AllAnswers, DueCounts, Grade, QueueEntry, QueueEntryKind};
use inza_core::{ShownCard, Store, StudyFilter};

use crate::app::{Navigate, Route};
use crate::card::{self, Ctx};
use crate::format;
use crate::lock;
use crate::palette::Command;
use crate::state::{AppState, StateEvent};
use crate::theme::{AppTheme, Palette};
use crate::ui::{self, Badge, Btn, Size};

actions!(
    study,
    [
        ShowAnswer,
        Again,
        Hard,
        Good,
        Easy,
        Undo,
        EditNote,
        Replay,
        BuryCard,
        SuspendCard,
        /// Tab in a typed-answer field: the card's next field.
        NextField,
        /// Shift-Tab: the card's previous field.
        PreviousField
    ]
);

/// The width of the card face's content (`.cf`: max 640).
const FACE_WIDTH: f32 = 640.0;

/// The longest answer time a review records, as in Anki.
const MAX_ANSWER_MS: u128 = 60_000;

/// A card on screen.
struct Shown {
    entry: QueueEntry,
    front: ShownCard,
    front_images: HashMap<String, Arc<RenderImage>>,
    /// After the reveal.
    back: Option<Revealed>,
    /// The back and the grade outcomes, read off the main thread while
    /// the front shows: the reveal does not wait for the core.
    ahead: Option<inza_core::Result<(ShownCard, AllAnswers)>>,
    /// That read, while it runs.
    reading: Option<Task<()>>,
    shown_at: Instant,
}

struct Revealed {
    card: ShownCard,
    images: HashMap<String, Arc<RenderImage>>,
    answers: AllAnswers,
    comparisons: HashMap<u32, TypedComparison>,
}

/// What the screen waits for before it takes the next key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wait {
    /// The reveal waits for the back, read ahead.
    Back,
    /// A store call runs ([`StudyView::run`]): an answer, a bury, an
    /// undo, or the read of the card to show.
    Store,
}

/// Which card a store call shows after it.
enum Pick {
    /// The next card of the queue.
    Next,
    /// This card (an undone card, the card on screen after an edit).
    Card(QueueEntry),
}

/// The card a store call read for the screen.
struct Next {
    entry: Option<QueueEntry>,
    front: Option<ShownCard>,
    counts: DueCounts,
    /// What undo takes back now (the core's `own_undo_label`).
    undo: Option<String>,
}

/// A study key that came while the screen waited. Keys apply after the
/// wait, in order, as they did when every step blocked the window.
#[derive(Clone, Copy, Debug)]
enum Key {
    Space,
    Reveal,
    Grade(Grade),
    Undo,
}

/// A change this session made to a card, so undo can show the card again.
struct Step {
    /// The core's undo label of the change.
    label: &'static str,
    entry: QueueEntry,
    grade: Option<Grade>,
}

pub struct StudyView {
    state: Entity<AppState>,
    focus: FocusHandle,
    filter: StudyFilter,
    title: String,
    counts: DueCounts,
    card: Option<Shown>,
    /// Answers this session, per grade.
    tally: [u32; 4],
    steps: Vec<Step>,
    /// What undo undoes, if anything.
    undo_label: Option<String>,
    hint_open: bool,
    /// The typed-answer fields; the card on screen uses the first
    /// `typed_slots.len()`, one per slot.
    typed: Vec<Entity<InputState>>,
    typed_slots: Vec<u32>,
    /// A screen that cannot show a card at all.
    error: Option<String>,
    /// A change that failed (the disk is full, another program holds the
    /// database): the card stays, and the learner can try again.
    notice: Option<String>,
    /// What the last answer or undo did besides the obvious: a leech, or
    /// the change an undo took back. The learner dismisses it.
    info: Option<String>,
    /// The grade being saved, shown pressed until the next card shows.
    pressed: Option<Grade>,
    /// Store calls run off the main thread; meanwhile keys wait.
    wait: Option<Wait>,
    keys: Vec<Key>,
    /// The store call in progress.
    work: Option<Task<()>>,
    /// The read of the card's media after a download.
    media_reading: Option<Task<()>>,
    /// A read of the queue counts after a sync.
    counting: Option<Task<()>>,
    /// False until the first card was read: the screen is blank, not
    /// "Done for now".
    loaded: bool,
    _subs: Vec<Subscription>,
}

impl StudyView {
    pub fn new(
        state: Entity<AppState>,
        deck: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = match &deck {
            Some(id) => state.read(cx).overview.deck_title(id),
            None => "All decks".to_string(),
        };
        let subs =
            vec![cx.subscribe_in(
                &state,
                window,
                |this, _, ev: &StateEvent, window, cx| match ev {
                    StateEvent::Synced => this.after_sync(window, cx),
                    StateEvent::MediaFetched => this.reload_media(window, cx),
                    StateEvent::ImagesReady => this.refresh_images(cx),
                },
            )];
        let mut view = StudyView {
            state,
            focus: cx.focus_handle(),
            filter: StudyFilter {
                decks: deck.into_iter().collect(),
                tags: Vec::new(),
            },
            title,
            counts: DueCounts::default(),
            card: None,
            tally: [0; 4],
            steps: Vec::new(),
            undo_label: None,
            hint_open: false,
            typed: Vec::new(),
            typed_slots: Vec::new(),
            error: None,
            notice: None,
            info: None,
            pressed: None,
            wait: None,
            keys: Vec::new(),
            work: None,
            media_reading: None,
            counting: None,
            loaded: false,
            _subs: subs,
        };
        view.load(Pick::Next, window, cx);
        view
    }

    /// The notice of a change that failed, for tests.
    #[cfg(test)]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The dismissible notice (a leech, an undo), for tests.
    #[cfg(test)]
    pub fn info(&self) -> Option<&str> {
        self.info.as_deref()
    }

    pub fn is_revealed(&self) -> bool {
        self.card.as_ref().is_some_and(|c| c.back.is_some())
    }

    /// The card on screen, for tests.
    #[cfg(test)]
    pub fn card_id(&self) -> Option<&str> {
        self.card.as_ref().map(|c| c.entry.card_id.as_str())
    }

    /// The first typed-answer field, for tests.
    #[cfg(test)]
    pub fn typed_text(&self, cx: &App) -> String {
        self.typed
            .first()
            .map_or_else(String::new, |i| i.read(cx).value().to_string())
    }

    /// Makes `n` empty typed-answer fields ready. ↵ in any of them shows
    /// the answer.
    fn typed_fields(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        while self.typed.len() < n {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Type the answer"));
            self._subs.push(cx.subscribe_in(
                &input,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::PressEnter { .. } => this.reveal(window, cx),
                    // A typed cloze shows the text in place as it is typed.
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            ));
            self.typed.push(input);
        }
        for input in &self.typed {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
    }

    #[cfg(test)]
    pub fn tally(&self) -> [u32; 4] {
        self.tally
    }

    #[cfg(test)]
    pub fn counts(&self) -> DueCounts {
        self.counts
    }

    /// After the reveal: (typed, correct) per typed slot, in slot order.
    #[cfg(test)]
    pub fn typed_results(&self) -> Vec<(String, bool)> {
        let Some(back) = self.card.as_ref().and_then(|c| c.back.as_ref()) else {
            return Vec::new();
        };
        let mut slots: Vec<_> = back.comparisons.iter().collect();
        slots.sort_by_key(|(slot, _)| **slot);
        slots
            .into_iter()
            .map(|(_, c)| (c.typed.clone(), c.correct))
            .collect()
    }

    /// Decoded images of the side on screen, for tests.
    #[cfg(test)]
    pub fn images_shown(&self) -> usize {
        self.card.as_ref().map_or(0, |c| match &c.back {
            Some(back) => back.images.len(),
            None => c.front_images.len(),
        })
    }

    /// The card tree of the front on screen, as JSON.
    #[cfg(test)]
    pub fn front_json(&self) -> String {
        self.card
            .as_ref()
            .map(|c| serde_json::to_string(&c.front.card).unwrap())
            .unwrap_or_default()
    }

    /// Whether the card on screen belongs to this note, or no card shows
    /// (screenshots).
    #[cfg(feature = "screenshot")]
    pub fn shows_note(&self, note_id: &str) -> bool {
        let suffix = format!(":{note_id}");
        self.card
            .as_ref()
            .is_none_or(|c| c.front.note_key.ends_with(&suffix))
    }

    /// Types into the first typed-answer field (screenshots).
    #[cfg(feature = "screenshot")]
    pub fn type_answer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.typed.first() {
            input.update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
        }
        cx.notify();
    }

    /// Runs a store call off the main thread, then shows the card it read.
    /// Keys that come meanwhile wait and apply after it, in order. When
    /// the call fails, the card stays and `fail` says why; when only the
    /// read of the next card fails, the screen shows that error.
    fn run<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&mut Store, &StudyFilter) -> inza_core::Result<(T, inza_core::Result<Next>)>
        + Send
        + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        fail: impl FnOnce(&mut Self, inza_core::Error, &App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (store, filter) = (self.state.read(cx).store_handle(), self.filter.clone());
        let job = cx
            .background_executor()
            .spawn(async move { work(&mut lock(&store), &filter) });
        self.wait = Some(Wait::Store);
        self.work = Some(cx.spawn_in(window, async move |this, cx| {
            let r = job.await;
            this.update_in(cx, |this, window, cx| {
                this.work = None;
                this.wait = None;
                this.pressed = None;
                match r {
                    Ok((t, next)) => {
                        this.notice = None;
                        done(this, t, cx);
                        this.present(next, window, cx);
                    }
                    Err(e) => {
                        fail(this, e, cx);
                        cx.notify();
                    }
                }
                this.replay_keys(window, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    /// Shows a card, or the end of the session.
    /// While a store call runs, nothing: it shows a card after it.
    fn load(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        if self.wait == Some(Wait::Store) {
            return;
        }
        self.run(
            move |store, filter| Ok(((), read_card(store, filter, pick))),
            |_, (), _| {},
            |_, _, _| {},
            window,
            cx,
        );
    }

    /// Puts a card read from the store on screen.
    fn present(
        &mut self,
        next: inza_core::Result<Next>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hint_open = false;
        self.loaded = true;
        if self.wait == Some(Wait::Back) {
            // The card it waited for is gone (an edit, an undo).
            self.wait = None;
            self.keys.clear();
        }
        let next = match next {
            Ok(n) => n,
            Err(e) => {
                self.error = Some(self.state.read(cx).problem("show the card", &e));
                return cx.notify();
            }
        };
        self.error = None;
        self.undo_label = next.undo;
        self.counts = next.counts;
        let images = self.state.update(cx, |state, cx| {
            next.front
                .as_ref()
                .map(|f| state.card_images(f, cx))
                .unwrap_or_default()
        });
        self.card = next.entry.zip(next.front).map(|(entry, front)| Shown {
            entry,
            front,
            front_images: images,
            back: None,
            ahead: None,
            reading: None,
            shown_at: Instant::now(),
        });
        self.typed_slots = self
            .card
            .as_ref()
            .map(|c| c.front.card.typed.iter().map(|t| t.slot).collect())
            .unwrap_or_default();
        self.typed_fields(self.typed_slots.len(), window, cx);
        self.focus_card(window, cx);
        self.read_ahead(window, cx);
        let Some(card) = &self.card else {
            return cx.notify();
        };
        let state = self.state.read(cx);
        state.fetch_missing(&card.front);
        if card.front.autoplay {
            state.play(&card.front, &autoplay_srcs(&card.front));
        }
        cx.notify();
    }

    /// Reads the back of the card on screen off the main thread.
    fn read_ahead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = &mut self.card else { return };
        if card.back.is_some() {
            return;
        }
        let id = card.entry.card_id.clone();
        let store = self.state.read(cx).store_handle();
        let read = cx.background_executor().spawn({
            let id = id.clone();
            async move {
                let mut store = lock(&store);
                let back = store.show_card(&id, Side::Back)?;
                let answers = store.preview_answers(&id)?;
                Ok((back, answers))
            }
        });
        card.ahead = None;
        card.reading = Some(cx.spawn_in(window, async move |this, cx| {
            let r = read.await;
            this.update_in(cx, |this, window, cx| {
                let Some(card) = this.card.as_mut().filter(|c| c.entry.card_id == id) else {
                    return;
                };
                card.reading = None;
                card.ahead = Some(r);
                if this.wait == Some(Wait::Back) {
                    this.wait = None;
                    this.reveal(window, cx);
                    this.replay_keys(window, cx);
                }
            })
            .ok();
        }));
    }

    /// While the screen waits, a key waits too: true when it was kept.
    fn hold(&mut self, key: Key) -> bool {
        if self.wait.is_some() {
            self.keys.push(key);
        }
        self.wait.is_some()
    }

    /// The wait is over: the keys that came during it, in order, until
    /// one of them waits again.
    fn replay_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys = std::mem::take(&mut self.keys);
        for (i, key) in keys.iter().enumerate() {
            if self.wait.is_some() {
                self.keys.extend_from_slice(&keys[i..]);
                return;
            }
            match *key {
                Key::Space => self.press_space(window, cx),
                Key::Reveal => self.reveal(window, cx),
                Key::Grade(g) => self.answer(g, window, cx),
                Key::Undo => self.undo(window, cx),
            }
        }
    }

    pub fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hold(Key::Reveal) {
            return;
        }
        let Some(card) = &mut self.card else { return };
        if card.back.is_some() {
            return;
        }
        let id = card.entry.card_id.clone();
        let ahead = card.ahead.take();
        if ahead.is_none() && card.reading.is_some() {
            // The back arrives in a moment; the reveal follows it.
            self.wait = Some(Wait::Back);
            return cx.notify();
        }
        let typed = self.typed_values(cx);
        let revealed = self.state.update(cx, |state, cx| {
            let (back, answers) = match ahead {
                Some(r) => r?,
                None => {
                    let mut store = state.store();
                    (
                        store.show_card(&id, Side::Back)?,
                        store.preview_answers(&id)?,
                    )
                }
            };
            let comparisons = back
                .card
                .typed
                .iter()
                .filter_map(|slot| {
                    Some((
                        slot.slot,
                        inza_core::compare_typed(
                            typed.get(&slot.slot).map_or("", String::as_str),
                            slot.expected.as_deref()?,
                        ),
                    ))
                })
                .collect();
            let images = state.card_images(&back, cx);
            Ok::<_, inza_core::Error>(Revealed {
                card: back,
                images,
                answers,
                comparisons,
            })
        });
        match revealed {
            Ok(back) => {
                self.notice = None;
                let state = self.state.read(cx);
                state.fetch_missing(&back.card);
                let autoplay = autoplay_srcs(&back.card);
                if back.card.autoplay && !autoplay.is_empty() {
                    state.play(&back.card, &autoplay);
                }
                if let Some(card) = &mut self.card {
                    card.back = Some(back);
                }
            }
            Err(e) => self.notice = Some(self.state.read(cx).problem("show the answer", &e)),
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// The focus goes to the first typed-answer field of the card before
    /// the reveal, else to the screen (for Space and 1–4).
    pub fn focus_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.typed.first() {
            Some(input) if !self.typed_slots.is_empty() && !self.is_revealed() => {
                input.update(cx, |i, cx| i.focus(window, cx))
            }
            _ => self.focus.focus(window, cx),
        }
    }

    /// Tab and Shift-Tab between the typed-answer fields of the card, in
    /// slot order, round from the last to the first.
    fn move_field(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.typed_slots.len();
        if n == 0 || self.is_revealed() {
            return;
        }
        let at = self.typed[..n]
            .iter()
            .position(|i| i.read(cx).focus_handle(cx).is_focused(window));
        let next = at.map_or(0, |i| (i as isize + by).rem_euclid(n as isize) as usize);
        self.typed[next].update(cx, |i, cx| i.focus(window, cx));
    }

    /// What each typed-answer field of the card holds, by slot.
    fn typed_values(&self, cx: &App) -> HashMap<u32, String> {
        self.typed_slots
            .iter()
            .zip(&self.typed)
            .map(|(slot, input)| (*slot, input.read(cx).value().to_string()))
            .collect()
    }

    /// Saves the answer and reads the next card off the main thread; the
    /// card stays on screen meanwhile.
    pub fn answer(&mut self, grade: Grade, window: &mut Window, cx: &mut Context<Self>) {
        if self.hold(Key::Grade(grade)) {
            return;
        }
        let Some(card) = self.card.as_ref().filter(|c| c.back.is_some()) else {
            return;
        };
        let ms = card.shown_at.elapsed().as_millis().min(MAX_ANSWER_MS) as u32;
        let entry = card.entry.clone();
        let id = entry.card_id.clone();
        self.pressed = Some(grade);
        self.run(
            move |store, filter| {
                let res = store.answer(&id, grade, ms, filter)?;
                let leech = if res.suspended {
                    Some("That card is a leech: it was suspended. Edit it or unsuspend it in its note.")
                } else if res.leeched {
                    Some("That card is a leech: it was tagged leech. Rewriting it often helps.")
                } else {
                    None
                };
                // The answer is saved; a failure to read the next card is
                // the screen's error, not the answer's.
                Ok((leech, finish(store, res.next, res.counts)))
            },
            move |this, leech, cx| {
                this.info = leech.map(str::to_string);
                this.tally[grade.as_number() as usize - 1] += 1;
                this.steps.push(Step {
                    label: "Answer",
                    entry,
                    grade: Some(grade),
                });
                this.state.update(cx, |s, cx| s.answered(cx));
            },
            |this, e, cx| this.notice = Some(this.state.read(cx).problem("save the answer", &e)),
            window,
            cx,
        );
    }

    /// Buries or suspends the card on screen, then shows the next one.
    fn set_aside(&mut self, suspend: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.wait.is_some() {
            return;
        }
        let Some(entry) = self.card.as_ref().map(|c| c.entry.clone()) else {
            return;
        };
        let ids = [entry.card_id.clone()];
        self.run(
            move |store, filter| {
                if suspend {
                    store.suspend(&ids, true)?;
                } else {
                    store.bury(&ids)?;
                }
                Ok(((), read_card(store, filter, Pick::Next)))
            },
            move |this, (), cx| {
                this.steps.push(Step {
                    label: if suspend { "Suspend" } else { "Bury" },
                    entry,
                    grade: None,
                });
                this.state.update(cx, |s, cx| s.changed(cx));
            },
            |this, e, cx| this.notice = Some(this.state.read(cx).problem("set the card aside", &e)),
            window,
            cx,
        );
    }

    /// Undoes the learner's last change in this app (the core's
    /// `undo_own`). When it was this session's answer, bury, or
    /// suspension, that card comes back; after another change, such as a
    /// note edit, the card on screen shows as it is now. A change of
    /// another program (another Inza window, the CLI) after it blocks
    /// undo, so Z never takes back that change.
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hold(Key::Undo) {
            return;
        }
        let step = self.steps.last().map(|s| (s.label, s.entry.clone()));
        let shown = self.card.as_ref().map(|c| c.entry.clone());
        self.run(
            move |store, filter| {
                let label = store.undo_own()?;
                let pick = match step {
                    Some((l, entry)) if l == label => Pick::Card(entry),
                    _ => shown.map_or(Pick::Next, Pick::Card),
                };
                Ok((label, read_card(store, filter, pick)))
            },
            |this, label, cx| {
                this.info = (label != "Answer").then(|| format!("Undone: {label}."));
                this.state.update(cx, |s, cx| s.changed(cx));
                if let Some(step) = this.steps.pop_if(|s| s.label == label)
                    && let Some(g) = step.grade
                {
                    let n = &mut this.tally[g.as_number() as usize - 1];
                    *n = n.saturating_sub(1);
                }
            },
            |this, e, cx| {
                this.undo_label = None;
                this.notice = match e {
                    inza_core::Error::NothingToUndo => None,
                    inza_core::Error::UndoBlocked => Some(
                        "Not undone: another program or a sync changed this account after your last change here. Undo takes back only your own last change."
                            .into(),
                    ),
                    // An import or a delete of review history stops undo.
                    inza_core::Error::Invalid(m) => Some(format::sentence(&m)),
                    e => Some(this.state.read(cx).problem("undo", &e)),
                }
            },
            window,
            cx,
        );
    }

    /// Shows the current card again from its front (after an edit or an
    /// undo); with no card, the next one.
    pub fn refresh_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pick = self
            .card
            .as_ref()
            .map_or(Pick::Next, |c| Pick::Card(c.entry.clone()));
        self.load(pick, window, cx);
    }

    fn shown_side(&self) -> Option<&ShownCard> {
        let card = self.card.as_ref()?;
        Some(card.back.as_ref().map_or(&card.front, |b| &b.card))
    }

    fn replay(&mut self, _: &Replay, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(shown) = self.shown_side() {
            self.state.read(cx).play(shown, &autoplay_srcs(shown));
        }
    }

    fn play_src(&self, src: &str, cx: &App) {
        if let Some(shown) = self.shown_side() {
            self.state.read(cx).play(shown, &[src.to_string()]);
        }
    }

    fn edit_note(&mut self, _: &EditNote, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = &self.card {
            window.dispatch_action(
                Box::new(Navigate(Route::Edit(card.front.note_key.clone()))),
                cx,
            );
        }
    }

    /// Space and ↵: the answer, then Good.
    fn space(&mut self, _: &ShowAnswer, window: &mut Window, cx: &mut Context<Self>) {
        self.press_space(window, cx);
    }

    fn press_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hold(Key::Space) {
            return;
        }
        if self.is_revealed() {
            self.answer(Grade::Good, window, cx);
        } else {
            self.reveal(window, cx);
        }
    }

    /// After a sync: a card may be due now, and the counts may differ.
    /// The counts are read off the main thread: a read of the queue reads
    /// every card, and a sync follows each push of another device.
    fn after_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.wait == Some(Wait::Store) {
            // The call in progress reads the card and the counts after it.
            return;
        }
        if self.card.is_none() {
            return self.load(Pick::Next, window, cx);
        }
        let (store, filter) = (self.state.read(cx).store_handle(), self.filter.clone());
        let read = cx
            .background_executor()
            .spawn(async move { lock(&store).queue(&filter).map(|q| q.counts) });
        self.counting = Some(cx.spawn(async move |this, cx| {
            let counts = read.await;
            this.update(cx, |this, cx| {
                this.counting = None;
                // A store call that started meanwhile brings newer counts.
                if let (Ok(c), None) = (counts, this.wait) {
                    this.counts = c;
                    cx.notify();
                }
            })
            .ok();
        }));
        // The note may have changed: read the back again.
        self.read_ahead(window, cx);
    }

    /// Media of the card on screen arrived: each side reads which of its
    /// media are still missing, and the new images show.
    fn reload_media(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = &self.card else { return };
        let id = card.entry.card_id.clone();
        let with_back = card.back.is_some();
        let store = self.state.read(cx).store_handle();
        // Off the main thread: a large note takes tens of ms to show, and
        // a sync may hold the connection.
        let read = cx.background_executor().spawn({
            let id = id.clone();
            async move {
                let mut store = lock(&store);
                let front = store.show_card(&id, Side::Front).ok().map(|c| c.media);
                let back = with_back
                    .then(|| store.show_card(&id, Side::Back).ok().map(|c| c.media))
                    .flatten();
                (front, back)
            }
        });
        self.media_reading = Some(cx.spawn_in(window, async move |this, cx| {
            let (front, back) = read.await;
            this.update_in(cx, |this, window, cx| {
                this.media_reading = None;
                let Some(card) = this.card.as_mut().filter(|c| c.entry.card_id == id) else {
                    return;
                };
                if let Some(m) = front {
                    card.front.media = m;
                }
                if let (Some(b), Some(m)) = (&mut card.back, back) {
                    b.card.media = m;
                }
                if card.back.is_none() {
                    // The back read ahead names the media as missing.
                    this.read_ahead(window, cx);
                }
                this.refresh_images(cx);
            })
            .ok();
        }));
    }

    /// Images of the card on screen that were decoded since it showed.
    fn refresh_images(&mut self, cx: &mut Context<Self>) {
        let Some(card) = &mut self.card else { return };
        self.state.update(cx, |state, cx| {
            card.front_images = state.card_images(&card.front, cx);
            if let Some(back) = &mut card.back {
                back.images = state.card_images(&back.card, cx);
            }
        });
        cx.notify();
    }

    /// The palette's commands for the card on screen.
    pub fn commands(&self) -> Vec<Command> {
        let mut out = Vec::new();
        if let Some(label) = &self.undo_label {
            out.push(Command::new("Undo", label.to_lowercase(), "Z", Undo));
        }
        let Some(card) = &self.card else { return out };
        out.push(Command::new("Edit", "note", "E", EditNote));
        out.push(Command::new("Bury", "card until tomorrow", "", BuryCard));
        out.push(Command::new("Suspend", "card", "", SuspendCard));
        if !card.front.card.autoplay.is_empty() {
            out.push(Command::new("Replay", "audio", "R", Replay));
        }
        out
    }
}

/// Reads the card a store call shows after it, with the queue counts.
fn read_card(store: &mut Store, filter: &StudyFilter, pick: Pick) -> inza_core::Result<Next> {
    let s = store.study_next(filter)?;
    let entry = match pick {
        Pick::Next => s.next,
        Pick::Card(e) => Some(e),
    };
    finish(store, entry, s.queue.counts)
}

/// The front of `entry` and the undo label, with counts the caller read.
fn finish(
    store: &mut Store,
    entry: Option<QueueEntry>,
    counts: DueCounts,
) -> inza_core::Result<Next> {
    let front = read_front(store, entry.as_ref())?;
    Ok(Next {
        entry,
        front,
        counts,
        undo: store.own_undo_label().ok().flatten(),
    })
}

/// The front of a card, if there is one.
fn read_front(
    store: &mut Store,
    entry: Option<&QueueEntry>,
) -> inza_core::Result<Option<ShownCard>> {
    entry
        .map(|e| store.show_card(&e.card_id, Side::Front))
        .transpose()
}

/// The asset paths a side plays on its own, in content order.
fn autoplay_srcs(shown: &ShownCard) -> Vec<String> {
    shown.card.autoplay.iter().map(|a| a.src.clone()).collect()
}

impl Focusable for StudyView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl StudyView {
    fn done_view(&self, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let answered: u32 = self.tally.iter().sum();
        let mut line = String::new();
        if answered > 0 {
            line.push_str(&format!(
                "{} answered this session. ",
                format::plural(answered as usize, "card")
            ));
        }
        line.push_str(&if self.counts.learning > 0 {
            format!(
                "{} come back soon.",
                format::plural(self.counts.learning as usize, "learning card")
            )
        } else {
            "Nothing else is due today.".to_string()
        });
        let mut row = div().flex().gap(px(8.0)).child(
            ui::button("back", "Back to decks", Btn::Solid, Size::Md, p).on_click(
                |_, window, cx| window.dispatch_action(Box::new(Navigate(Route::Decks)), cx),
            ),
        );
        if let Some(label) = &self.undo_label {
            row = row.child(ui::hint_side(
                ui::button("undo", format::undo_text(label), Btn::Ghost, Size::Md, p)
                    .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
                "Z",
                p,
            ));
        }
        ui::page(
            "study",
            div()
                .child(ui::page_head(self.title.clone(), p))
                .children(self.info_notice(p, cx))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(16.0))
                        .py(px(32.0))
                        .child(ui::heading("Done for now.", p))
                        .child(ui::body(line, p))
                        .child(row),
                ),
        )
    }

    fn info_notice(&self, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let info = self.info.clone()?;
        Some(ui::dismissible_notice(
            info,
            Box::new(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.info = None;
                cx.notify();
            })),
            p,
        ))
    }

    /// The session count, the queue counts with the current queue marked,
    /// and the progress meter.
    fn head(&self, kind: QueueEntryKind, p: &Palette) -> Div {
        let answered: u32 = self.tally.iter().sum();
        let c = self.counts;
        let total = answered + crate::state::due(&c);
        let count = |n: u32, color: Hsla, current: bool| {
            ui::count(n, color, 64.0, 20.0, current, p)
                .px(px(8.0))
                .line_height(px(36.0))
        };
        let learning = matches!(
            kind,
            QueueEntryKind::Learning | QueueEntryKind::InterdayLearning
        );
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(6.0))
                            .child(ui::text(
                                format::number(answered),
                                28.0,
                                34.0,
                                FontWeight::SEMIBOLD,
                                p.ink,
                            ))
                            .child(ui::text(
                                format!("/ {}", format::number(total)),
                                16.0,
                                34.0,
                                FontWeight::NORMAL,
                                p.ink3,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(count(c.new, p.easy_ink, kind == QueueEntryKind::New))
                            .child(count(c.learning, p.again_ink, learning))
                            .child(count(c.review, p.good_ink, kind == QueueEntryKind::Review)),
                    ),
            )
            .child(ui::meter(
                if total > 0 {
                    answered as f32 / total as f32
                } else {
                    0.0
                },
                6.0,
                true,
                p.ink2,
                p,
            ))
    }

    fn grade_bar(&self, answers: &AllAnswers, p: &Palette, cx: &mut Context<Self>) -> Div {
        let next = [&answers.again, &answers.hard, &answers.good, &answers.easy]
            .map(|o| format::next_interval(&o.schedule));
        let this = cx.entity().downgrade();
        let on_grade: ui::OnGrade = Rc::new(move |grade, window, cx| {
            let _ = this.update(cx, |v, cx| v.answer(grade, window, cx));
        });
        ui::grade_bar(Some(next), self.pressed, on_grade, p)
    }
}

impl Render for StudyView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let root = div()
            .key_context("Study")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::space))
            .on_action(
                cx.listener(|this, _: &Again, window, cx| this.answer(Grade::Again, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &Hard, window, cx| this.answer(Grade::Hard, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &Good, window, cx| this.answer(Grade::Good, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &Easy, window, cx| this.answer(Grade::Easy, window, cx)),
            )
            .on_action(cx.listener(|this, _: &Undo, window, cx| this.undo(window, cx)))
            .on_action(cx.listener(Self::edit_note))
            .on_action(
                cx.listener(|this, _: &NextField, window, cx| this.move_field(1, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousField, window, cx| this.move_field(-1, window, cx)),
            )
            .on_action(cx.listener(Self::replay))
            .on_action(
                cx.listener(|this, _: &BuryCard, window, cx| this.set_aside(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SuspendCard, window, cx| this.set_aside(true, window, cx)),
            )
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0));
        if let Some(e) = &self.error {
            return root.child(ui::page(
                "study",
                div()
                    .child(ui::error_notice(e.clone(), &p))
                    .child(div().child(
                        ui::button("back", "Back to decks", Btn::Default, Size::Md, &p).on_click(
                            |_, window, cx| {
                                window.dispatch_action(Box::new(Navigate(Route::Decks)), cx)
                            },
                        ),
                    )),
            ));
        }
        let Some(card) = &self.card else {
            if !self.loaded {
                // The first card is being read: no "Done for now" flash.
                return root;
            }
            return root.child(self.done_view(&p, cx));
        };

        // The card: the back keeps the front's content on top.
        let this = cx.entity().downgrade();
        let play: card::Play = Rc::new(move |src, _, cx| {
            let _ = this.update(cx, |view, cx| view.play_src(src, cx));
        });
        let (shown, ctx) = match &card.back {
            Some(back) => (
                &back.card,
                Ctx {
                    comparisons: back.comparisons.clone(),
                    images: back.images.clone(),
                    on_play: Some(play),
                    ..Ctx::plain(p, FACE_WIDTH)
                },
            ),
            None => {
                let this = cx.entity().downgrade();
                let toggle: card::Toggle = Rc::new(move |_, cx| {
                    let _ = this.update(cx, |view, cx| {
                        view.hint_open = !view.hint_open;
                        cx.notify();
                    });
                });
                (
                    &card.front,
                    Ctx {
                        hint_open: self.hint_open,
                        on_toggle_hint: Some(toggle),
                        inputs: self
                            .typed_slots
                            .iter()
                            .copied()
                            .zip(self.typed.iter().cloned())
                            .collect(),
                        typed: self.typed_values(cx),
                        images: card.front_images.clone(),
                        on_play: Some(play),
                        ..Ctx::plain(p, FACE_WIDTH)
                    },
                )
            }
        };
        let (badge_kind, badge_text) = match card.entry.kind {
            QueueEntryKind::New => (Badge::New, "new"),
            QueueEntryKind::Learning | QueueEntryKind::InterdayLearning => {
                (Badge::Learn, "learning")
            }
            QueueEntryKind::Review => (Badge::Review, "review"),
        };
        let face = div().flex().justify_center().child(
            div()
                .w(px(FACE_WIDTH))
                .max_w_full()
                .child(card::face(&shown.card, &ctx)),
        );
        let note_id = shown.note_key.split_once(':').map_or("", |(_, n)| n);
        let card_el = card::chrome_with(
            format!("{} · {note_id}", shown.deck_title),
            ui::badge(badge_text, badge_kind, &p).into_any_element(),
            face.into_any_element(),
            true,
            &p,
        );

        // The dock: the answer bar or the grade bar, then the tools.
        let bar: AnyElement = match &card.back {
            Some(back) => self.grade_bar(&back.answers, &p, cx).into_any_element(),
            None => ui::reveal_button(&p)
                .on_click(cx.listener(|this, _, window, cx| this.reveal(window, cx)))
                .into_any_element(),
        };
        let mut tools_left = div().flex().gap(px(8.0)).child(ui::hint_side(
            ui::button("edit", "Edit note", Btn::Ghost, Size::Sm, &p)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(EditNote), cx)),
            "E",
            &p,
        ));
        if !shown.card.autoplay.is_empty() {
            tools_left = tools_left.child(ui::hint_side(
                ui::button("replay", "Replay", Btn::Ghost, Size::Sm, &p)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Replay), cx)),
                "R",
                &p,
            ));
        }
        let undo = match &self.undo_label {
            Some(label) => ui::button("undo", format::undo_text(label), Btn::Ghost, Size::Sm, &p)
                .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
            None => ui::button_disabled("undo", "Undo", Size::Sm, &p),
        };
        let tools = div()
            .flex()
            .justify_between()
            .items_center()
            .child(tools_left)
            .child(ui::hint_side(undo, "Z", &p));
        let notice = self
            .notice
            .clone()
            .map(|n| ui::error_notice(n, &p).debug_selector(|| "study-notice".into()));
        let dock = div().w_full().flex().justify_center().bg(p.bg).child(
            div()
                .w_full()
                .max_w(px(760.0))
                .px(px(24.0))
                .pt(px(12.0))
                .pb(px(16.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .children(notice)
                .child(bar)
                .child(tools),
        );
        root.child(
            ui::page(
                "study",
                div()
                    .child(self.head(card.entry.kind, &p))
                    .children(self.info_notice(&p, cx))
                    .child(card_el),
            )
            .pb(px(0.0)),
        )
        .child(dock)
    }
}
