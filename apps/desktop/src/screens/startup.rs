//! The window the app opens instead of the account when the account
//! cannot open: a damaged or locked database, missing permissions, a full
//! disk. It says what happened and what to do; a GUI app that only wrote
//! to stderr would seem not to start at all.

use std::path::PathBuf;

use gpui_kit::*;

use crate::theme::{AppTheme, FONT_UI};
use crate::ui::{self, Btn, Size};

pub struct StartupError {
    pub message: String,
    /// The account directory, shown in the file manager.
    pub dir: Option<PathBuf>,
}

impl Render for StartupError {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let p = &p;
        let mut actions = div().flex().gap(px(12.0));
        if let Some(dir) = self.dir.clone() {
            actions = actions.child(
                ui::button("reveal", "Show the folder", Btn::Default, Size::Md, p)
                    .on_click(move |_, _, cx| cx.reveal_path(&dir)),
            );
        }
        actions = actions.child(
            ui::button("quit", "Quit", Btn::Solid, Size::Md, p).on_click(|_, _, cx| cx.quit()),
        );
        let col = div()
            .child(ui::page_head("Inza cannot open your account", p))
            .child(ui::error_notice(self.message.clone(), p))
            .child(actions);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .text_color(p.ink)
            .font_family(FONT_UI)
            .child(ui::page("startup-error", col))
    }
}
