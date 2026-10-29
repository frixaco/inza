//! Study: one card at a time. Space shows the answer, 1–4 grade (Again,
//! Hard, Good, Easy; Good is the primary button), Z or ⌘Z undoes, E edits
//! the note, R replays the audio. Autoplay follows the deck preset (DECK
//! §11 Rendering).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::input::InputState;
use gpui_kit::*;
use inza_core::render::{Section, Side, TypedComparison};
use inza_core::sched::{AllAnswers, DueCounts, Grade, QueueEntry, QueueEntryKind};
use inza_core::{ShownCard, StudyFilter};

use crate::app::{InzaApp, Screen, card_images, page, page_head};
use crate::card::{self, Ctx};
use crate::theme::{FONT_MONO, FONT_UI, Palette};
use crate::ui::{self, Badge, Btn, Size};

/// The width of the card face's content (`.cf`: max 640).
const FACE_WIDTH: f32 = 640.0;

pub struct Current {
    pub id: String,
    pub kind: QueueEntryKind,
    pub front: ShownCard,
    pub shown_at: Instant,
}

pub struct StudyState {
    pub filter: StudyFilter,
    pub title: String,
    pub current: Option<Current>,
    pub counts: DueCounts,
    pub revealed: bool,
    pub back: Option<ShownCard>,
    pub answers: Option<AllAnswers>,
    pub front_images: HashMap<String, Arc<RenderImage>>,
    pub back_images: HashMap<String, Arc<RenderImage>>,
    pub comparisons: HashMap<u32, TypedComparison>,
    pub tally: [u32; 4],
    /// Grades of this session, for undo.
    pub history: Vec<u8>,
    pub pressed: Option<u8>,
    pub hint_open: bool,
    pub typed: Entity<InputState>,
    pub error: Option<String>,
}

const GRADES: [(&str, u8); 4] = [("Again", 1), ("Hard", 2), ("Good", 3), ("Easy", 4)];

impl InzaApp {
    pub fn start_study(&mut self, deck: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let title = match &deck {
            Some(id) => self
                .decks
                .iter()
                .find(|d| d.deck.id == *id)
                .map_or(id.clone(), |d| d.deck.title.clone()),
            None => "All decks".to_string(),
        };
        let typed = cx.new(|cx| InputState::new(window, cx).placeholder("Type the answer"));
        self.study = Some(StudyState {
            filter: StudyFilter {
                decks: deck.into_iter().collect(),
                tags: Vec::new(),
            },
            title,
            current: None,
            counts: DueCounts::default(),
            revealed: false,
            back: None,
            answers: None,
            front_images: HashMap::new(),
            back_images: HashMap::new(),
            comparisons: HashMap::new(),
            tally: [0; 4],
            history: Vec::new(),
            pressed: None,
            hint_open: false,
            typed,
            error: None,
        });
        self.go(Screen::Study, window, cx);
        self.study_next(window, cx);
    }

    /// Shows the next card of the queue (or the done state).
    pub fn study_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(filter) = self.study.as_ref().map(|s| s.filter.clone()) else { return };
        let next = self.store().next_card(&filter);
        match next {
            Ok(entry) => self.study_show(entry, window, cx),
            Err(e) => {
                if let Some(s) = &mut self.study {
                    s.error = Some(e.to_string());
                }
            }
        }
        cx.notify();
    }

    fn study_show(&mut self, entry: Option<QueueEntry>, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(st) = &mut self.study else { return };
        st.revealed = false;
        st.back = None;
        st.answers = None;
        st.comparisons.clear();
        st.back_images.clear();
        st.pressed = None;
        st.hint_open = false;
        st.typed.update(cx, |i, cx| i.set_value("", window, cx));
        let mut s = store.lock().unwrap();
        let counts = s.queue(&st.filter).map(|q| q.counts);
        drop(s);
        match counts {
            Ok(c) => st.counts = c,
            Err(e) => st.error = Some(e.to_string()),
        }
        let Some(entry) = entry else {
            st.current = None;
            self.focus.focus(window, cx);
            return;
        };
        let mut s = store.lock().unwrap();
        match s.show_card(&entry.card_id, Side::Front) {
            Ok(front) => {
                st.front_images = card_images(&mut self.images, &s, &front);
                let has_typed = front
                    .card
                    .front
                    .iter()
                    .any(|sec| matches!(sec, Section::TypedInput { .. }));
                let auto = if front.autoplay { media_bytes(&s, &front) } else { Vec::new() };
                drop(s);
                if let Some(sync) = &self.sync {
                    let missing = missing_media(&front);
                    if !missing.is_empty() {
                        sync.fetch(missing);
                    }
                }
                st.current = Some(Current {
                    id: entry.card_id,
                    kind: entry.kind,
                    front,
                    shown_at: Instant::now(),
                });
                if has_typed {
                    st.typed.update(cx, |i, cx| i.focus(window, cx));
                } else {
                    self.focus.focus(window, cx);
                }
                if let Some(a) = &self.audio {
                    a.play(auto);
                }
            }
            Err(e) => st.error = Some(e.to_string()),
        }
    }

    pub fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(st) = &mut self.study else { return };
        let Some(cur) = &st.current else { return };
        if st.revealed {
            return;
        }
        let mut s = store.lock().unwrap();
        let back = s.show_card(&cur.id, Side::Back);
        let answers = s.preview_answers(&cur.id);
        match (back, answers) {
            (Ok(back), Ok(answers)) => {
                let typed = st.typed.read(cx).value().to_string();
                st.comparisons = back
                    .card
                    .typed
                    .iter()
                    .filter_map(|slot| {
                        let expected = slot.expected.as_deref()?;
                        Some((slot.slot, inza_core::compare_typed(&typed, expected)))
                    })
                    .collect();
                st.back_images = card_images(&mut self.images, &s, &back);
                if let Some(sync) = &self.sync {
                    let missing = missing_media(&back);
                    if !missing.is_empty() {
                        sync.fetch(missing);
                    }
                }
                let auto = if back.autoplay { media_bytes(&s, &back) } else { Vec::new() };
                st.back = Some(back);
                st.answers = Some(answers);
                st.revealed = true;
                if let Some(a) = &self.audio
                    && !auto.is_empty()
                {
                    a.play(auto);
                }
            }
            (Err(e), _) | (_, Err(e)) => st.error = Some(e.to_string()),
        }
        drop(s);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub fn answer(&mut self, grade: u8, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(st) = &mut self.study else { return };
        let Some(cur) = &st.current else { return };
        if !st.revealed {
            return;
        }
        let Some(g) = Grade::from_number(grade as u32) else { return };
        let ms = cur.shown_at.elapsed().as_millis().min(60_000) as u32;
        st.pressed = Some(grade);
        let r = store.lock().unwrap().answer(&cur.id, g, ms, &st.filter);
        match r {
            Ok(res) => {
                st.tally[grade as usize - 1] += 1;
                st.history.push(grade);
                st.counts = res.counts;
                let next = res.next;
                self.study_show(next, window, cx);
                self.changed(cx);
            }
            Err(e) => st.error = Some(e.to_string()),
        }
        cx.notify();
    }

    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let r = self.store().undo();
        match r {
            Ok(_) => {
                if let Some(st) = &mut self.study
                    && let Some(g) = st.history.pop()
                {
                    st.tally[g as usize - 1] = st.tally[g as usize - 1].saturating_sub(1);
                }
                self.study_next(window, cx);
                self.changed(cx);
            }
            Err(inza_core::Error::NothingToUndo) => {}
            Err(e) => {
                if let Some(st) = &mut self.study {
                    st.error = Some(e.to_string());
                }
            }
        }
        cx.notify();
    }

    /// Plays the current side's autoplay list again.
    pub fn replay(&mut self) {
        let Some(st) = &self.study else { return };
        let shown = if st.revealed { st.back.as_ref() } else { st.current.as_ref().map(|c| &c.front) };
        if let (Some(shown), Some(a)) = (shown, &self.audio) {
            a.play(media_bytes(&self.store(), shown));
        }
    }

    /// Plays one audio or video asset of the current card.
    pub fn play_src(&mut self, src: &str) {
        let Some(st) = &self.study else { return };
        let shown = if st.revealed { st.back.as_ref() } else { st.current.as_ref().map(|c| &c.front) };
        let Some(info) = shown.and_then(|s| s.media.get(src)) else { return };
        if let (Ok(Some(bytes)), Some(a)) = (self.store().get_media(&info.sha256), &self.audio) {
            a.play(vec![bytes]);
        }
    }

    pub fn study_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(st) = &self.study else { return false };
        let revealed = st.revealed;
        let note = st.current.as_ref().map(|c| c.front.note_key.clone());
        match key {
            "space" | "enter" => {
                if st.current.is_none() {
                    return false;
                }
                if revealed {
                    self.answer(3, window, cx)
                } else {
                    self.reveal(window, cx)
                }
            }
            "1" | "2" | "3" | "4" if revealed => self.answer(key.parse().unwrap_or(3), window, cx),
            "z" => self.undo(window, cx),
            "e" => match note {
                Some(k) => self.open_edit(k, Screen::Study, window, cx),
                None => return false,
            },
            "r" => self.replay(),
            _ => return false,
        }
        true
    }

    /// After a sync: a new card may be due, the counts may have changed.
    pub fn study_after_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(st) = &self.study else { return };
        if st.current.is_none() {
            self.study_next(window, cx);
        } else if let Ok(q) = self.store.lock().unwrap().queue(&st.filter)
            && let Some(st) = &mut self.study
        {
            st.counts = q.counts;
        }
    }

    /// Media of the current card arrived: show it.
    pub fn study_refresh_media(&mut self, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let Some(st) = &mut self.study else { return };
        let Some(cur) = &mut st.current else { return };
        let mut s = store.lock().unwrap();
        if let Ok(front) = s.show_card(&cur.id, Side::Front) {
            st.front_images = card_images(&mut self.images, &s, &front);
            cur.front.media = front.media;
        }
        if let Some(back) = &mut st.back
            && let Ok(b) = s.show_card(&cur.id, Side::Back)
        {
            st.back_images = card_images(&mut self.images, &s, &b);
            back.media = b.media;
        }
        cx.notify();
    }

    /// Re-renders the current card (after an edit).
    pub fn study_refresh_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entry = self.study.as_ref().and_then(|s| {
            s.current.as_ref().map(|c| QueueEntry {
                card_id: c.id.clone(),
                note_id: String::new(),
                deck_id: c.front.deck_id.clone(),
                kind: c.kind,
                due_ms: None,
            })
        });
        if entry.is_some() {
            self.study_show(entry, window, cx);
        }
    }

    pub fn render_study(&mut self, p: &Palette, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let Some(st) = &self.study else {
            return page("study", false, div().child(ui::body("Nothing to study.", p))).into_any_element();
        };
        let answered: u32 = st.tally.iter().sum();
        let left = st.counts.new + st.counts.learning + st.counts.review;
        if let Some(e) = &st.error {
            return page(
                "study",
                false,
                div()
                    .child(ui::notice(Some(p.again), p).child(ui::error_text(e.clone(), p)))
                    .child(
                        div().child(
                            ui::button("back", "Back to decks", Btn::Default, Size::Md, p)
                                .on_click(cx.listener(|this, _, window, cx| this.go(Screen::Decks, window, cx))),
                        ),
                    ),
            )
            .into_any_element();
        }
        let Some(cur) = &st.current else {
            let line = format!(
                "{}{}",
                if answered > 0 {
                    format!("{} cards answered this session. ", ui::fmt_int(answered))
                } else {
                    String::new()
                },
                if st.counts.learning > 0 {
                    format!("{} learning cards come back soon.", st.counts.learning)
                } else {
                    "Nothing else is due today.".to_string()
                }
            );
            let mut row = div().flex().gap(px(8.0)).child(
                ui::button("back", "Back to decks", Btn::Solid, Size::Md, p)
                    .on_click(cx.listener(|this, _, window, cx| this.go(Screen::Decks, window, cx))),
            );
            if !st.history.is_empty() {
                row = row.child(
                    ui::button("undo", "Undo last answer", Btn::Ghost, Size::Md, p)
                        .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
                );
            }
            return page(
                "study",
                false,
                div().child(page_head(st.title.clone(), p)).child(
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
            .into_any_element();
        };

        // Head: session count, counts with the current queue framed, meter.
        let kind = cur.kind;
        let lg = |n: u32, color: Hsla, current: bool| {
            let mut d = div()
                .relative()
                .w(px(64.0))
                .px(px(8.0))
                .flex()
                .justify_end()
                .font_family(FONT_UI)
                .text_size(px(20.0))
                .line_height(px(36.0))
                .font_weight(if n > 0 { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .text_color(if n > 0 { color } else { p.ink3 })
                .child(ui::fmt_int(n));
            if current && n > 0 {
                d = d.child(div().absolute().bottom_0().left_0().w_full().h(px(2.0)).bg(color));
            }
            d
        };
        let total = answered + left;
        let head = div()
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
                            .child(ui::text(ui::fmt_int(answered), 28.0, 34.0, FontWeight::SEMIBOLD, p.ink))
                            .child(ui::text(format!("/ {}", ui::fmt_int(total)), 16.0, 34.0, FontWeight::NORMAL, p.ink3)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(lg(st.counts.new, p.easy_ink, kind == QueueEntryKind::New))
                            .child(lg(
                                st.counts.learning,
                                p.again_ink,
                                matches!(kind, QueueEntryKind::Learning | QueueEntryKind::InterdayLearning),
                            ))
                            .child(lg(st.counts.review, p.good_ink, kind == QueueEntryKind::Review)),
                    ),
            )
            .child(ui::meter(
                if total > 0 { answered as f32 / total as f32 } else { 0.0 },
                6.0,
                true,
                p.ink2,
                p,
            ));

        // The card: the back (front area kept on top) or the front.
        let this = cx.entity().downgrade();
        let toggle: card::Toggle = Rc::new(move |_, cx| {
            let _ = this.update(cx, |app, cx| {
                if let Some(st) = &mut app.study {
                    st.hint_open = !st.hint_open;
                }
                cx.notify();
            });
        });
        let this = cx.entity().downgrade();
        let play: card::Play = Rc::new(move |src, _, cx| {
            let _ = this.update(cx, |app, _| app.play_src(src));
        });
        let (shown, ctx) = match (&st.back, st.revealed) {
            (Some(back), true) => (
                back,
                Ctx {
                    comparisons: st.comparisons.clone(),
                    images: st.back_images.clone(),
                    on_play: Some(play),
                    ..Ctx::plain(*p, FACE_WIDTH)
                },
            ),
            _ => (
                &cur.front,
                Ctx {
                    hint_open: st.hint_open,
                    on_toggle_hint: Some(toggle),
                    input: Some(st.typed.clone()),
                    images: st.front_images.clone(),
                    on_play: Some(play),
                    ..Ctx::plain(*p, FACE_WIDTH)
                },
            ),
        };
        let (badge_kind, badge_text) = match kind {
            QueueEntryKind::New => (Badge::New, "new"),
            QueueEntryKind::Learning | QueueEntryKind::InterdayLearning => (Badge::Learn, "learning"),
            QueueEntryKind::Review => (Badge::Review, "review"),
        };
        let card_el = card::chrome_with(
            shown.deck_title.clone(),
            ui::badge(badge_text, badge_kind, p).into_any_element(),
            div().flex().justify_center().child(div().w(px(FACE_WIDTH)).max_w_full().child(card::face(&shown.card, &ctx))).into_any_element(),
            true,
            p,
        );

        // Dock: the answer bar or the grade bar, then the tools.
        let bar: AnyElement = if st.revealed {
            self.grade_bar(p, cx).into_any_element()
        } else {
            ui::button("reveal", "", Btn::Solid, Size::Xl, p)
                .w_full()
                .child(ui::text("Show answer", 17.0, 20.0, FontWeight::SEMIBOLD, p.bg))
                .child(ui::kbd("Space", p, true))
                .on_click(cx.listener(|this, _, window, cx| this.reveal(window, cx)))
                .into_any_element()
        };
        let has_audio = !shown.card.autoplay.is_empty();
        let mut tools_left = div().flex().gap(px(8.0)).child(ui::hint_side(
            ui::button("edit", "Edit note", Btn::Ghost, Size::Sm, p).on_click(cx.listener(|this, _, window, cx| {
                let key = this.study.as_ref().and_then(|s| s.current.as_ref()).map(|c| c.front.note_key.clone());
                if let Some(k) = key {
                    this.open_edit(k, Screen::Study, window, cx);
                }
            })),
            "E",
            p,
        ));
        if has_audio {
            tools_left = tools_left.child(ui::hint_side(
                ui::button("replay", "Replay", Btn::Ghost, Size::Sm, p)
                    .on_click(cx.listener(|this, _, _, _| this.replay())),
                "R",
                p,
            ));
        }
        let undo = if st.history.is_empty() {
            ui::button_disabled("undo", "Undo", Size::Sm, p)
        } else {
            ui::button("undo", "Undo", Btn::Ghost, Size::Sm, p)
                .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx)))
        };
        let tools = div()
            .flex()
            .justify_between()
            .items_center()
            .child(tools_left)
            .child(ui::hint_side(undo, "Z", p));
        let dock = div().w_full().flex().justify_center().border_t_1().border_color(p.line).bg(p.bg).child(
            div()
                .w_full()
                .max_w(px(760.0))
                .px(px(24.0))
                .pt(px(12.0))
                .pb(px(16.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(bar)
                .child(tools),
        );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .child(page("study", false, div().child(head).child(card_el)).pb(px(0.0)))
            .child(dock)
            .into_any_element()
    }

    fn grade_bar(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let st = self.study.as_ref();
        let answers = st.and_then(|s| s.answers.as_ref());
        let pressed = st.and_then(|s| s.pressed);
        let buttons = GRADES.iter().map(|(label, grade)| {
            let grade = *grade;
            let good = grade == 3;
            let (tone, fill, fill_edge, on) = match grade {
                1 => (p.again_ink, p.again, p.again_press, gpui_kit::white()),
                2 => (p.hard_ink, p.hard, p.hard_press, p.on_hard),
                3 => (p.on_good, p.good_press, p.good_press, p.on_good),
                _ => (p.easy_ink, p.easy, p.easy_press, gpui_kit::white()),
            };
            let (mut face, mut edge, mut tone, mut sub) = if good {
                (p.good, p.good, tone, p.on_good)
            } else {
                (p.surface, p.line_strong, tone, p.ink2)
            };
            if pressed == Some(grade) {
                (face, edge, tone, sub) = (fill, fill_edge, on, on);
            }
            let ivl = answers
                .map(|a| {
                    let o = match grade {
                        1 => &a.again,
                        2 => &a.hard,
                        3 => &a.good,
                        _ => &a.easy,
                    };
                    ui::fmt_next(&o.schedule)
                })
                .unwrap_or_default();
            let hover = if good { p.good_press } else { p.hover };
            div()
                .id(("grade", grade as usize))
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
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(
                    div()
                        .absolute()
                        .top(px(5.0))
                        .left(px(8.0))
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(sub.opacity(0.6))
                        .child(grade.to_string()),
                )
                .child(ui::text(*label, 16.0, 20.0, FontWeight::SEMIBOLD, tone))
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(12.0))
                        .line_height(px(16.0))
                        .text_color(sub)
                        .child(ivl),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.answer(grade, window, cx)))
        });
        div().flex().w_full().gap(px(8.0)).children(buttons)
    }
}

/// Blobs a side names that are not on this device yet.
fn missing_media(shown: &ShownCard) -> Vec<String> {
    shown
        .media
        .values()
        .filter(|m| !m.available)
        .map(|m| m.sha256.clone())
        .collect()
}

/// The bytes of a side's autoplay list that are on this device.
fn media_bytes(s: &inza_core::Store, shown: &ShownCard) -> Vec<Vec<u8>> {
    shown
        .card
        .autoplay
        .iter()
        .filter_map(|item| {
            let info = shown.media.get(&item.src)?;
            s.get_media(&info.sha256).ok().flatten()
        })
        .collect()
}
