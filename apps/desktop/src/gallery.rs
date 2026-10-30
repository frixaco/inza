//! The fixture gallery: fixtures on the left, the selected card's front and
//! back on the right. Space reveals the back, 1–4 grade (Again, Hard, Good,
//! Easy) and move to the next card, ↑/↓ change the fixture, T switches the
//! theme.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::input::InputState;
use gpui_kit::*;
use inza_render::Side;

use crate::card::{self, Ctx};
use crate::fixtures::{self, Fixture};
use crate::theme::{AppTheme, FONT_UI, Palette};
use crate::ui;

/// Width of one card in the gallery.
pub const CARD_WIDTH: f32 = 520.0;

pub struct Gallery {
    fixtures: Rc<Vec<Fixture>>,
    selected: usize,
    variant: usize,
    revealed: bool,
    hint_open: bool,
    last_grade: Option<u8>,
    input: Entity<InputState>,
    focus: FocusHandle,
}

const GRADES: [&str; 4] = ["Again", "Hard", "Good", "Easy"];

impl Gallery {
    pub fn new(
        fixtures: Rc<Vec<Fixture>>,
        selected: usize,
        revealed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Type the answer"));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Gallery {
            selected: selected.min(fixtures.len().saturating_sub(1)),
            fixtures,
            variant: 0,
            revealed,
            hint_open: false,
            last_grade: None,
            input,
            focus,
        }
    }

    fn select(
        &mut self,
        index: usize,
        variant: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = index;
        self.variant = variant;
        self.revealed = false;
        self.hint_open = false;
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn next_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fixture) = self.fixtures.get(self.selected) else {
            return;
        };
        if self.variant + 1 < fixture.variants.len() {
            self.select(self.selected, self.variant + 1, window, cx);
        } else {
            self.select((self.selected + 1) % self.fixtures.len(), 0, window, cx);
        }
    }

    fn grade(&mut self, grade: u8, window: &mut Window, cx: &mut Context<Self>) {
        if !self.revealed {
            return;
        }
        self.last_grade = Some(grade);
        self.next_card(window, cx);
    }

    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revealed = true;
        // Leave the answer field, so 1–4 grade.
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let input_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let key = event.keystroke.key.as_str();
        let m = &event.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        if input_focused {
            if key == "enter" || key == "escape" {
                if key == "enter" {
                    self.reveal(window, cx);
                } else {
                    self.focus.focus(window, cx);
                }
                cx.stop_propagation();
            }
            return;
        }
        match key {
            "space" => {
                if self.revealed {
                    self.grade(3, window, cx);
                } else {
                    self.reveal(window, cx);
                }
            }
            "1" | "2" | "3" | "4" => self.grade(key.parse().unwrap_or(3), window, cx),
            "down" | "j" => {
                let next = (self.selected + 1).min(self.fixtures.len().saturating_sub(1));
                self.select(next, 0, window, cx);
            }
            "up" | "k" => self.select(self.selected.saturating_sub(1), 0, window, cx),
            "right" | "left" => {
                let n = self
                    .fixtures
                    .get(self.selected)
                    .map_or(1, |f| f.variants.len().max(1));
                let v = if key == "right" {
                    (self.variant + 1) % n
                } else {
                    (self.variant + n - 1) % n
                };
                self.select(self.selected, v, window, cx);
            }
            "t" => {
                let dark = !AppTheme::palette(cx).dark;
                AppTheme::set(dark, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn sidebar(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.fixtures.iter().enumerate().map(|(i, f)| {
            let selected = i == self.selected;
            let mut row = div()
                .id(("fixture", i))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .child(
                    div()
                        .font_family(FONT_UI)
                        .text_size(px(15.0))
                        .line_height(px(20.0))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(p.ink)
                        .child(f.name.clone()),
                )
                .child(
                    div()
                        .font_family(FONT_UI)
                        .text_size(px(13.0))
                        .line_height(px(18.0))
                        .text_color(p.ink3)
                        .truncate()
                        .child(f.description.clone()),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.select(i, 0, window, cx)));
            row = if selected {
                row.bg(p.hover)
            } else {
                row.hover(|s| s.bg(p.hover))
            };
            row
        });
        div()
            .flex()
            .flex_col()
            .w(px(300.0))
            .h_full()
            .flex_none()
            .border_r_1()
            .border_color(p.line)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(20.0))
                    .h(px(56.0))
                    .child(div().size(px(10.0)).rounded_full().bg(p.orange))
                    .child(
                        div()
                            .font_family(FONT_UI)
                            .text_size(px(17.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.ink)
                            .child("Inza"),
                    )
                    .child(ui::legend(
                        format!("Card fixtures · {}", self.fixtures.len()),
                        p,
                    )),
            )
            .child(
                div()
                    .id("fixture-list")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .px(px(8.0))
                    .pb(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(rows),
            )
    }

    fn tabs(&self, fixture: &Fixture, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = fixture.variants.iter().enumerate().map(|(i, v)| {
            let selected = i == self.variant;
            let label = if v.is_empty() {
                "default".to_string()
            } else {
                v.clone()
            };
            div()
                .id(("variant", i))
                .h(px(44.0))
                .px(px(7.0))
                .flex()
                .items_center()
                .border_b_2()
                .border_color(if selected { p.ink } else { transparent_black() })
                .cursor_pointer()
                .font_family(FONT_UI)
                .text_size(px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if selected { p.ink } else { p.ink3 })
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let s = this.selected;
                    this.select(s, i, window, cx)
                }))
        });
        div()
            .flex()
            .flex_row()
            .border_b_1()
            .border_color(p.line)
            .children(tabs)
    }
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let fixtures = self.fixtures.clone();
        let mut main = div()
            .id("main")
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_y_scroll()
            .px(px(32.0))
            .pb(px(48.0))
            .flex()
            .flex_col()
            .gap(px(20.0));

        let theme_button = div()
            .id("theme-toggle")
            .h(px(36.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(10.0))
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .font_family(FONT_UI)
            .text_size(px(14.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.ink2)
            .child(if p.dark { "Light theme" } else { "Dark theme" })
            .child(ui::kbd("T", &p, false))
            .on_click(cx.listener(|_, _, _, cx| {
                let dark = !AppTheme::palette(cx).dark;
                AppTheme::set(dark, cx);
            }));

        if let Some(fixture) = fixtures.get(self.selected) {
            let variant = fixture
                .variants
                .get(self.variant)
                .cloned()
                .unwrap_or_default();
            let front = fixture.render(&variant, Side::Front);
            let back = fixture.render(&variant, Side::Back);
            let title = format!(
                "{} · {}",
                fixture.name,
                if variant.is_empty() {
                    "default"
                } else {
                    &variant
                }
            );
            let this = cx.entity().downgrade();
            let toggle: card::Toggle = Rc::new(move |_, cx| {
                let _ = this.update(cx, |g, cx| {
                    g.hint_open = !g.hint_open;
                    cx.notify();
                });
            });
            let mut typed = HashMap::new();
            typed.insert(0, self.input.read(cx).value().to_string());
            let comparisons = back
                .as_ref()
                .map(|b| fixtures::comparisons(b, &typed))
                .unwrap_or_default();
            let ctx_front = Ctx {
                hint_open: self.hint_open,
                on_toggle_hint: Some(toggle),
                inputs: vec![(0, self.input.clone())],
                typed: typed.clone(),
                ..Ctx::plain(p, CARD_WIDTH - 50.0)
            };
            let ctx_back = Ctx {
                comparisons,
                ..Ctx::plain(p, CARD_WIDTH - 50.0)
            };

            main = main.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .pt(px(16.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .font_family(FONT_UI)
                                    .text_size(px(28.0))
                                    .line_height(px(34.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.ink)
                                    .child(fixture.name.clone()),
                            )
                            .child(
                                div()
                                    .font_family(FONT_UI)
                                    .text_size(px(14.0))
                                    .line_height(px(20.0))
                                    .text_color(p.ink3)
                                    .max_w(px(900.0))
                                    .child(fixture.description.clone()),
                            ),
                    )
                    .child(theme_button),
            );
            main = main.child(self.tabs(fixture, &p, cx));

            let column = |caption: &'static str, card: Option<AnyElement>| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .w(px(CARD_WIDTH))
                    .flex_none()
                    .child(ui::legend(caption, &p))
                    .children(card)
            };
            let front_card = front.as_ref().map(|c| {
                card::chrome(title.clone(), c, card::face(c, &ctx_front), &p).into_any_element()
            });
            let back_card = if self.revealed {
                back.as_ref().map(|c| {
                    card::chrome(title.clone(), c, card::face(c, &ctx_back), &p).into_any_element()
                })
            } else {
                Some(
                    div()
                        .h(px(360.0))
                        .rounded(px(14.0))
                        .border_1()
                        .border_color(p.line)
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(ui::legend("Press Space to show the answer", &p))
                        .into_any_element(),
                )
            };
            main = main.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(24.0))
                    .items_start()
                    .child(column("Front", front_card))
                    .child(column("Back", back_card)),
            );

            let bar = if self.revealed {
                let this = cx.entity().downgrade();
                let on_grade: ui::OnGrade = Rc::new(move |grade, window, cx| {
                    let _ = this.update(cx, |g, cx| g.grade(grade.as_number() as u8, window, cx));
                });
                ui::grade_bar(None, on_grade, &p).into_any_element()
            } else {
                ui::reveal_button(&p)
                    .on_click(cx.listener(|this, _, window, cx| this.reveal(window, cx)))
                    .into_any_element()
            };
            let mut footer = div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .w(px(CARD_WIDTH * 2.0 + 24.0))
                .child(bar);
            if let Some(g) = self.last_grade {
                footer = footer.child(ui::legend(
                    format!(
                        "Last grade: {} · ↑ ↓ fixture · ← → card",
                        GRADES[g as usize - 1]
                    ),
                    &p,
                ));
            } else {
                footer = footer.child(ui::legend(
                    "Space shows the answer · 1–4 grade · ↑ ↓ fixture · ← → card",
                    &p,
                ));
            }
            main = main.child(footer);
        }

        let _ = window;
        div()
            .id("gallery")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .flex_row()
            .bg(p.bg)
            .text_color(p.ink)
            .font_family(FONT_UI)
            .child(self.sidebar(&p, cx))
            .child(main)
    }
}
