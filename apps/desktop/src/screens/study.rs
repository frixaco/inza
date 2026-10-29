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
use inza_core::{ShownCard, StudyFilter};

use crate::app::{Navigate, Route};
use crate::card::{self, Ctx};
use crate::palette::Command;
use crate::state::{AppState, StateEvent};
use crate::theme::{AppTheme, FONT_MONO, Palette};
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
        SuspendCard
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
    shown_at: Instant,
}

struct Revealed {
    card: ShownCard,
    images: HashMap<String, Arc<RenderImage>>,
    answers: AllAnswers,
    comparisons: HashMap<u32, TypedComparison>,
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
                    StateEvent::MediaFetched => this.reload_media(cx),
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
            _subs: subs,
        };
        view.next(window, cx);
        view
    }

    /// The notice of a change that failed, for tests.
    #[cfg(test)]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn is_revealed(&self) -> bool {
        self.card.as_ref().is_some_and(|c| c.back.is_some())
    }

    /// The card on screen.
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

    /// The card tree of the front on screen, as JSON.
    #[cfg(test)]
    pub fn front_json(&self) -> String {
        self.card
            .as_ref()
            .map(|c| serde_json::to_string(&c.front.card).unwrap())
            .unwrap_or_default()
    }

    /// Answers Good until the card of this note shows; returns how many
    /// answers that took (screenshots).
    #[cfg(feature = "screenshot")]
    pub fn skip_to_note(
        &mut self,
        note_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let suffix = format!(":{note_id}");
        let mut n = 0;
        while let Some(card) = &self.card {
            if card.front.note_key.ends_with(&suffix) || n == 50 {
                break;
            }
            self.reveal(window, cx);
            self.answer(Grade::Good, window, cx);
            n += 1;
        }
        n
    }

    /// Types into the first typed-answer field (screenshots).
    #[cfg(feature = "screenshot")]
    pub fn type_answer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.typed.first() {
            input.update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
        }
        cx.notify();
    }

    /// Shows the next card of the queue, or the end of the session.
    fn next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.state.read(cx).store().next_card(&self.filter);
        match next {
            Ok(entry) => self.show(entry, window, cx),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn show(&mut self, entry: Option<QueueEntry>, window: &mut Window, cx: &mut Context<Self>) {
        self.hint_open = false;
        let state = self.state.clone();
        let shown = state.update(cx, |state, cx| {
            let mut store = state.store();
            let counts = store.queue(&self.filter).map(|q| q.counts);
            let front = entry
                .as_ref()
                .map(|e| store.show_card(&e.card_id, Side::Front))
                .transpose();
            self.undo_label = store.undo_label().ok().flatten();
            drop(store);
            let front = front?;
            let images = front
                .as_ref()
                .map(|f| state.card_images(f, cx))
                .unwrap_or_default();
            Ok::<_, inza_core::Error>((counts?, front, images))
        });
        let (counts, front, images) = match shown {
            Ok(x) => x,
            Err(e) => {
                self.error = Some(e.to_string());
                return cx.notify();
            }
        };
        self.counts = counts;
        self.card = entry.zip(front).map(|(entry, front)| Shown {
            entry,
            front,
            front_images: images,
            back: None,
            shown_at: Instant::now(),
        });
        self.typed_slots = self
            .card
            .as_ref()
            .map(|c| c.front.card.typed.iter().map(|t| t.slot).collect())
            .unwrap_or_default();
        self.typed_fields(self.typed_slots.len(), window, cx);
        self.focus_card(window, cx);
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

    pub fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = &self.card else { return };
        if card.back.is_some() {
            return;
        }
        let id = card.entry.card_id.clone();
        let typed = self.typed_values(cx);
        let revealed = self.state.update(cx, |state, cx| {
            let mut store = state.store();
            let back = store.show_card(&id, Side::Back)?;
            let answers = store.preview_answers(&id)?;
            drop(store);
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
            Err(e) => self.notice = Some(format!("Inza could not show the answer: {e}")),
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

    /// What each typed-answer field of the card holds, by slot.
    fn typed_values(&self, cx: &App) -> HashMap<u32, String> {
        self.typed_slots
            .iter()
            .zip(&self.typed)
            .map(|(slot, input)| (*slot, input.read(cx).value().to_string()))
            .collect()
    }

    pub fn answer(&mut self, grade: Grade, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.card.as_ref().filter(|c| c.back.is_some()) else {
            return;
        };
        let ms = card.shown_at.elapsed().as_millis().min(MAX_ANSWER_MS) as u32;
        let entry = card.entry.clone();
        let r = self
            .state
            .read(cx)
            .store()
            .answer(&entry.card_id, grade, ms, &self.filter);
        match r {
            Ok(res) => {
                self.notice = None;
                self.tally[grade.as_number() as usize - 1] += 1;
                self.steps.push(Step {
                    label: "Answer",
                    entry,
                    grade: Some(grade),
                });
                self.state.update(cx, |s, cx| s.changed(cx));
                self.show(res.next, window, cx);
            }
            Err(e) => {
                self.notice = Some(format!("Inza could not save the answer: {e}"));
                cx.notify();
            }
        }
    }

    /// Buries or suspends the card on screen, then shows the next one.
    fn set_aside(&mut self, suspend: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.card.as_ref().map(|c| c.entry.clone()) else {
            return;
        };
        let ids = [entry.card_id.clone()];
        let r = {
            let state = self.state.read(cx);
            let mut store = state.store();
            if suspend {
                store.suspend(&ids, true)
            } else {
                store.bury(&ids)
            }
        };
        match r {
            Ok(()) => {
                self.notice = None;
                self.steps.push(Step {
                    label: if suspend { "Suspend" } else { "Bury" },
                    entry,
                    grade: None,
                });
                self.state.update(cx, |s, cx| s.changed(cx));
                self.next(window, cx);
            }
            Err(e) => {
                self.notice = Some(format!("Inza could not set the card aside: {e}"));
                cx.notify();
            }
        }
    }

    /// Undoes the last change. When it was this session's answer, bury, or
    /// suspension, that card comes back.
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let r = self.state.read(cx).store().undo();
        match r {
            Ok(label) => {
                self.notice = None;
                self.state.update(cx, |s, cx| s.changed(cx));
                match self.steps.pop_if(|s| s.label == label) {
                    Some(step) => {
                        if let Some(g) = step.grade {
                            let n = &mut self.tally[g.as_number() as usize - 1];
                            *n = n.saturating_sub(1);
                        }
                        self.show(Some(step.entry), window, cx);
                    }
                    // Another change, such as a note edit: show the card
                    // as it is now.
                    None => self.refresh_card(window, cx),
                }
            }
            Err(inza_core::Error::NothingToUndo) => {}
            Err(e) => {
                self.notice = Some(format!("Inza could not undo: {e}"));
                cx.notify();
            }
        }
    }

    /// Shows the current card again from its front (after an edit or an
    /// undo); with no card, the next one.
    pub fn refresh_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.card.as_ref().map(|c| c.entry.clone()) {
            Some(entry) => self.show(Some(entry), window, cx),
            None => self.next(window, cx),
        }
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
        if self.is_revealed() {
            self.answer(Grade::Good, window, cx);
        } else {
            self.reveal(window, cx);
        }
    }

    /// After a sync: a card may be due now, and the counts may differ.
    fn after_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.card.is_none() {
            return self.next(window, cx);
        }
        let queue = self.state.read(cx).store().queue(&self.filter);
        if let Ok(q) = queue {
            self.counts = q.counts;
            cx.notify();
        }
    }

    /// Media of the card on screen arrived: show it.
    fn reload_media(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.card_id().map(str::to_string) else {
            return;
        };
        let reloaded = self.state.update(cx, |state, cx| {
            let front = state.store().show_card(&id, Side::Front).ok()?;
            let back = state.store().show_card(&id, Side::Back).ok()?;
            let images = (state.card_images(&front, cx), state.card_images(&back, cx));
            Some((front.media, back.media, images))
        });
        let (Some((front_media, back_media, (front_images, back_images))), Some(card)) =
            (reloaded, &mut self.card)
        else {
            return;
        };
        card.front.media = front_media;
        card.front_images = front_images;
        if let Some(back) = &mut card.back {
            back.card.media = back_media;
            back.images = back_images;
        }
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
                plural(answered, "card")
            ));
        }
        line.push_str(&if self.counts.learning > 0 {
            format!(
                "{} come back soon.",
                plural(self.counts.learning, "learning card")
            )
        } else {
            "Nothing else is due today.".to_string()
        });
        let mut row = div().flex().gap(px(8.0)).child(
            ui::button("back", "Back to decks", Btn::Solid, Size::Md, p).on_click(
                |_, window, cx| window.dispatch_action(Box::new(Navigate(Route::Decks)), cx),
            ),
        );
        if self.undo_label.is_some() {
            row = row.child(ui::hint_side(
                ui::button("undo", "Undo", Btn::Ghost, Size::Md, p)
                    .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
                "Z",
                p,
            ));
        }
        ui::page(
            "study",
            false,
            div().child(ui::page_head(self.title.clone(), p)).child(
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

    /// The session count, the queue counts with the current queue marked,
    /// and the progress meter.
    fn head(&self, kind: QueueEntryKind, p: &Palette) -> Div {
        let answered: u32 = self.tally.iter().sum();
        let c = self.counts;
        let total = answered + c.new + c.learning + c.review;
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
                                ui::fmt_int(answered),
                                28.0,
                                34.0,
                                FontWeight::SEMIBOLD,
                                p.ink,
                            ))
                            .child(ui::text(
                                format!("/ {}", ui::fmt_int(total)),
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
        let buttons = Grade::ALL.into_iter().map(|grade| {
            let n = grade.as_number();
            let (label, outcome) = match grade {
                Grade::Again => ("Again", &answers.again),
                Grade::Hard => ("Hard", &answers.hard),
                Grade::Good => ("Good", &answers.good),
                Grade::Easy => ("Easy", &answers.easy),
            };
            let good = grade == Grade::Good;
            // `.grade--*`: the label tone, and the fill while pressed.
            let (tone, fill, fill_edge, on) = match grade {
                Grade::Again => (p.again_ink, p.again, p.again_press, p.on_again),
                Grade::Hard => (p.hard_ink, p.hard, p.hard_press, p.on_hard),
                Grade::Good => (p.on_good, p.good_press, p.good_press, p.on_good),
                Grade::Easy => (p.easy_ink, p.easy, p.easy_press, p.on_easy),
            };
            let (face, edge, sub, hover) = if good {
                (p.good, p.good, p.on_good, p.good_press)
            } else {
                (p.surface, p.line_strong, p.ink2, p.hover)
            };
            div()
                .id(("grade", n as usize))
                .relative()
                .h(px(56.0))
                .flex_basis(px(0.0))
                .flex_grow(if good { 1.4 } else { 1.0 })
                .min_w(px(0.0))
                .px(px(6.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(2.0))
                .bg(face)
                .border_1()
                .border_color(edge)
                .rounded(px(10.0))
                .shadow(card::shadow(p))
                .text_color(tone)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(fill).border_color(fill_edge).text_color(on))
                .child(
                    div()
                        .absolute()
                        .top(px(5.0))
                        .left(px(8.0))
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(sub.opacity(0.6))
                        .child(n.to_string()),
                )
                .child(
                    div()
                        .text_size(px(16.0))
                        .line_height(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(12.0))
                        .line_height(px(16.0))
                        .text_color(sub)
                        .child(ui::fmt_next(&outcome.schedule)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.answer(grade, window, cx)))
        });
        div().flex().w_full().gap(px(8.0)).children(buttons)
    }
}

fn plural(n: u32, word: &str) -> String {
    format!("{} {word}{}", ui::fmt_int(n), if n == 1 { "" } else { "s" })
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
                false,
                div()
                    .child(ui::notice(Some(p.again), &p).child(ui::error_text(e.clone(), &p)))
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
        let card_el = card::chrome_with(
            shown.deck_title.clone(),
            ui::badge(badge_text, badge_kind, &p).into_any_element(),
            face.into_any_element(),
            true,
            &p,
        );

        // The dock: the answer bar or the grade bar, then the tools.
        let bar: AnyElement = match &card.back {
            Some(back) => self.grade_bar(&back.answers, &p, cx).into_any_element(),
            None => ui::button("reveal", "", Btn::Solid, Size::Xl, &p)
                .w_full()
                .child(ui::text(
                    "Show answer",
                    17.0,
                    20.0,
                    FontWeight::SEMIBOLD,
                    p.bg,
                ))
                .child(ui::kbd("Space", &p, true))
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
            Some(_) => ui::button("undo", "Undo", Btn::Ghost, Size::Sm, &p)
                .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
            None => ui::button_disabled("undo", "Undo", Size::Sm, &p),
        };
        let tools = div()
            .flex()
            .justify_between()
            .items_center()
            .child(tools_left)
            .child(ui::hint_side(undo, "Z", &p));
        let notice = self.notice.clone().map(|n| {
            ui::notice(Some(p.again), &p)
                .debug_selector(|| "study-notice".into())
                .child(ui::error_text(n, &p))
        });
        let dock = div()
            .w_full()
            .flex()
            .justify_center()
            .border_t_1()
            .border_color(p.line)
            .bg(p.bg)
            .child(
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
                false,
                div().child(self.head(card.entry.kind, &p)).child(card_el),
            )
            .pb(px(0.0)),
        )
        .child(dock)
    }
}
