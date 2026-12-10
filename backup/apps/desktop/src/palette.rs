//! The command palette (design system B.10): ⌘K from anywhere. It lists
//! commands as boxed actions; running one dispatches it in the window, so
//! the palette does not know what a command does.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme::{AppTheme, Palette};
use crate::ui;

/// One row: a verb, its object (matched and highlighted), and a meta.
pub struct Command {
    pub verb: SharedString,
    pub object: SharedString,
    pub meta: SharedString,
    pub action: Box<dyn Action>,
}

impl Command {
    pub fn new(
        verb: impl Into<SharedString>,
        object: impl Into<SharedString>,
        meta: impl Into<SharedString>,
        action: impl Action,
    ) -> Command {
        Command {
            verb: verb.into(),
            object: object.into(),
            meta: meta.into(),
            action: Box::new(action),
        }
    }

    /// The object contains the text, or the whole command starts with it
    /// ("stu", "study kai").
    fn matches(&self, needle: &str) -> bool {
        needle.is_empty()
            || self.object.to_lowercase().contains(needle)
            || format!("{} {}", self.verb, self.object)
                .to_lowercase()
                .starts_with(needle)
    }
}

pub enum PaletteEvent {
    Run(Box<dyn Action>),
    Dismiss,
}

pub struct PaletteView {
    input: Entity<InputState>,
    commands: Vec<Command>,
    /// Indices into `commands` that match the query.
    shown: Vec<usize>,
    selected: usize,
    scroll: ScrollHandle,
    _subs: [Subscription; 2],
}

impl EventEmitter<PaletteEvent> for PaletteView {}

impl PaletteView {
    pub fn new(commands: Vec<Command>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search decks and commands"));
        input.update(cx, |i, cx| i.focus(window, cx));
        let on_input = cx.subscribe(&input, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.filter(cx);
            }
        });
        // ↑, ↓, ↵, and Esc steer the list while the field has focus. The
        // field would take ↑ and ↓ itself, so they are caught before key
        // bindings run.
        let this = cx.weak_entity();
        let window_id = window.window_handle().window_id();
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            let k = &ev.keystroke;
            let key = k.key.as_str();
            if window.window_handle().window_id() != window_id
                || k.modifiers.modified()
                || !matches!(key, "up" | "down" | "enter" | "escape")
            {
                return;
            }
            let steered = this.update(cx, |this, cx| match key {
                "up" => this.step(-1, cx),
                "down" => this.step(1, cx),
                "enter" => this.run(this.selected, cx),
                _ => cx.emit(PaletteEvent::Dismiss),
            });
            if steered.is_ok() {
                cx.stop_propagation();
            }
        });
        let mut palette = PaletteView {
            input,
            shown: Vec::new(),
            commands,
            selected: 0,
            scroll: ScrollHandle::new(),
            _subs: [on_input, keys],
        };
        palette.filter(cx);
        palette
    }

    fn needle(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_lowercase()
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let needle = self.needle(cx);
        self.shown = (0..self.commands.len())
            .filter(|&i| self.commands[i].matches(&needle))
            .collect();
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.shown.len() as isize;
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + by).rem_euclid(n) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn run(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(&i) = self.shown.get(row) {
            cx.emit(PaletteEvent::Run(self.commands[i].action.boxed_clone()));
        }
    }

    fn row(
        &self,
        row: usize,
        needle: &str,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = &self.commands[self.shown[row]];
        let selected = row == self.selected;
        let name = div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .gap(px(5.0))
            .child(ui::text(
                c.verb.clone(),
                16.0,
                24.0,
                FontWeight::NORMAL,
                p.ink,
            ))
            .child(highlight(&c.object, needle, p));
        div()
            .id(("palette-item", row))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.0))
            .h(px(44.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .when(selected, |d| d.bg(p.hover))
            .child(name)
            .child(ui::meta(c.meta.clone(), p).whitespace_nowrap())
            .child(
                div()
                    .w(px(22.0))
                    .when(selected, |d| d.child(ui::kbd("↵", p, false))),
            )
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.selected != row {
                    this.selected = row;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.run(row, cx)))
    }
}

/// The palette item text with the match in bold.
fn highlight(s: &str, needle: &str, p: &Palette) -> Div {
    let t = |s: &str, weight| ui::text(s.to_string(), 16.0, 24.0, weight, p.ink);
    // Lowercasing can change byte lengths; highlight only when it did not.
    let lower = s.to_lowercase();
    let at = (!needle.is_empty() && lower.len() == s.len())
        .then(|| lower.find(needle))
        .flatten();
    match at {
        Some(i) => div()
            .flex()
            .child(t(&s[..i], FontWeight::NORMAL))
            .child(t(&s[i..i + needle.len()], FontWeight::BOLD))
            .child(t(&s[i + needle.len()..], FontWeight::NORMAL)),
        None => div().child(t(s, FontWeight::NORMAL)),
    }
}

impl Render for PaletteView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let needle = self.needle(cx);
        let mut list = div()
            .id("palette-list")
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .max_h(px(46.0 * 9.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(px(8.0))
            .pb(px(8.0));
        if self.shown.is_empty() {
            list = list.child(
                div()
                    .px(px(10.0))
                    .pt(px(12.0))
                    .pb(px(16.0))
                    .child(ui::small(
                        format!("No deck or command matches “{needle}”."),
                        &p,
                    )),
            );
        }
        for row in 0..self.shown.len() {
            list = list.child(self.row(row, &needle, &p, cx));
        }
        let foot_item = |keys: &[&'static str], label: &'static str| {
            let mut d = div().flex().items_center().gap(px(4.0));
            for k in keys {
                d = d.child(ui::kbd(*k, &p, false));
            }
            d.child(ui::meta(label, &p))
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
                            .child(Input::new(&self.input).appearance(false)),
                    )
                    .child(ui::kbd("Esc", &p, false)),
            )
            .child(
                div()
                    .px(px(16.0))
                    .pt(px(12.0))
                    .pb(px(6.0))
                    .child(ui::legend("Decks and commands", &p)),
            )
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
                cx.listener(|_, _, _, cx| cx.emit(PaletteEvent::Dismiss)),
            )
            .child(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::Command;

    gpui_kit::actions!(test, [Noop]);

    #[test]
    fn a_query_matches_the_object_anywhere_and_the_verb_at_its_start() {
        let c = Command::new("Study", "Kaishi 1.5k", "", Noop);
        assert!(c.matches(""));
        assert!(c.matches("1.5"));
        assert!(c.matches("stu"));
        assert!(c.matches("study kai"));
        assert!(!c.matches("udy"));
        assert!(!c.matches("study 1.5"));
        assert!(!c.matches("browse"));
    }
}
