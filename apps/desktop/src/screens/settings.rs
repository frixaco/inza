//! Settings: theme, the study day (day start and time zone, one setting
//! for every device), server and sign-in, sync, and where the data lives.

use std::time::SystemTime;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::*;

use crate::account::ThemeChoice;
use crate::format;
use crate::net::Prompt;
use crate::state::{AppState, StateEvent};
use crate::theme::{AppTheme, Palette};
use crate::ui::{self, Btn, Size};

pub struct SettingsView {
    state: Entity<AppState>,
    focus: FocusHandle,
    server: Entity<InputState>,
    user: Entity<InputState>,
    day_start: Entity<InputState>,
    timezone: Entity<InputState>,
    /// This computer's IANA zone.
    here: Option<String>,
    /// The result of the last save in the study day section.
    day_result: Option<Result<(), String>>,
    /// The result of the last save in the account section.
    account_result: Option<Result<&'static str, String>>,
    _subs: [Subscription; 2],
}

impl SettingsView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (server, user) = {
            let a = state.read(cx).account();
            (
                a.server(),
                a.cfg.user.clone().unwrap_or_else(|| "dev-user".into()),
            )
        };
        let input = |v: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(v))
        };
        let mut view = SettingsView {
            focus: cx.focus_handle(),
            server: input(server, window, cx),
            user: input(user, window, cx),
            day_start: input(String::new(), window, cx),
            timezone: input(String::new(), window, cx),
            here: iana_time_zone::get_timezone().ok(),
            day_result: None,
            account_result: None,
            _subs: [
                cx.observe(&state, |_, _, cx| cx.notify()),
                // Another device may change the study day.
                cx.subscribe_in(&state, window, |this, _, ev: &StateEvent, window, cx| {
                    if matches!(ev, StateEvent::Synced) {
                        this.show_study_day(window, cx);
                    }
                }),
            ],
            state,
        };
        view.show_study_day(window, cx);
        view
    }

    /// Fills the study day fields from the database.
    fn show_study_day(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(u) = self.state.read(cx).store().user_settings() else {
            return;
        };
        let day = u.settings.day_start_hour.to_string();
        self.day_start
            .update(cx, |i, cx| i.set_value(day, window, cx));
        self.timezone
            .update(cx, |i, cx| i.set_value(u.settings.timezone, window, cx));
    }

    fn save_study_day(&mut self, cx: &mut Context<Self>) {
        let day = self.day_start.read(cx).value().trim().to_string();
        let tz = self.timezone.read(cx).value().trim().to_string();
        let r = (|| {
            let hour = parse_hour(&day)?;
            let mut s = self.state.read(cx).store();
            s.user_settings()
                .and_then(|mut u| {
                    u.settings.day_start_hour = hour;
                    u.settings.timezone = tz;
                    s.set_user_settings(&u)
                })
                .map_err(|e| format!("Inza could not save the study day: {e}"))
        })();
        if r.is_ok() {
            self.state.update(cx, |s, cx| s.changed(cx));
        }
        self.day_result = Some(r);
        cx.notify();
    }

    fn save_server(&mut self, cx: &mut Context<Self>) -> bool {
        let url = self.server.read(cx).value().to_string();
        let r = self.state.update(cx, |s, cx| s.set_server(&url, cx));
        let ok = r.is_ok();
        self.account_result = Some(r.map(|()| "Server saved."));
        cx.notify();
        ok
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        if !self.save_server(cx) {
            return;
        }
        self.account_result = None;
        let user = self.user.read(cx).value().trim().to_string();
        let user = if user.is_empty() {
            "dev-user".to_string()
        } else {
            user
        };
        self.state.update(cx, |s, cx| s.sign_in(user, cx));
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        let r = self.state.update(cx, |s, cx| s.sign_out(cx));
        self.account_result = Some(r.map(|()| "Signed out."));
        cx.notify();
    }

    fn appearance(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let theme = self.state.read(cx).account().cfg.theme;
        let state = self.state.clone();
        let choice = |c: ThemeChoice| {
            let state = state.clone();
            Box::new(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                state.update(cx, |s, cx| s.set_theme(c, cx)).ok();
            }) as ui::OnClick
        };
        ui::section("Appearance", None, p).child(ui::settings(
            [ui::setting_row(
                "Theme",
                Some("This computer only".into()),
                ui::seg(
                    "theme",
                    vec![
                        (
                            "Light".into(),
                            theme == ThemeChoice::Light,
                            choice(ThemeChoice::Light),
                        ),
                        (
                            "Dark".into(),
                            theme == ThemeChoice::Dark,
                            choice(ThemeChoice::Dark),
                        ),
                        (
                            "System".into(),
                            theme == ThemeChoice::System,
                            choice(ThemeChoice::System),
                        ),
                    ],
                    p,
                ),
                p,
            )],
            p,
        ))
    }

    fn study_day(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let mut tz = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(240.0)).child(Input::new(&self.timezone)));
        if let Some(z) = self.here.clone() {
            tz = tz.child(
                ui::button("tz-here", "Use this computer's", Btn::Ghost, Size::Sm, p).on_click(
                    cx.listener(move |this, _, window, cx| {
                        let z = z.clone();
                        this.timezone.update(cx, |i, cx| i.set_value(z, window, cx));
                    }),
                ),
            );
        }
        let mut save = div().flex().items_center().gap(px(12.0)).child(
            ui::button("save-day", "Save study day", Btn::Default, Size::Md, p)
                .on_click(cx.listener(|this, _, _, cx| this.save_study_day(cx))),
        );
        match &self.day_result {
            Some(Ok(())) => {
                save = save.child(ui::meta("Saved. It syncs to your other devices.", p))
            }
            Some(Err(e)) => save = save.child(ui::error_text(e.clone(), p)),
            None => {}
        }
        ui::section(
            "Study day",
            Some(ui::legend("one setting for all your devices", p).into_any_element()),
            p,
        )
        .child(ui::settings(
            [
                ui::setting_row(
                    "Next day starts at",
                    Some("Cards due “today” and burying use this hour. Default 4".into()),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().w(px(72.0)).child(Input::new(&self.day_start)))
                        .child(ui::small(":00", p)),
                    p,
                ),
                ui::setting_row(
                    "Time zone",
                    Some(
                        format!(
                            "This computer: {}",
                            self.here.as_deref().unwrap_or("unknown")
                        )
                        .into(),
                    ),
                    tz,
                    p,
                ),
            ],
            p,
        ))
        .child(save)
    }

    fn account(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let (signed_in, name, user) = {
            let a = state.account();
            (
                a.signed_in(),
                a.cfg.account.clone(),
                a.cfg.user.clone().unwrap_or_default(),
            )
        };
        let st = &state.sync_status;
        let mut section = ui::section("Account and sync", None, p).child(ui::setting_row(
            "Server",
            Some("The Inza server this computer syncs with".into()),
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(280.0)).child(Input::new(&self.server)))
                .child(
                    ui::button("save-server", "Save", Btn::Ghost, Size::Sm, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.save_server(cx);
                        }),
                    ),
                ),
            p,
        ));
        if signed_in {
            let mut hint = format!(
                "{} · {}",
                name.unwrap_or_else(|| "Signed in".into()),
                if st.syncing {
                    "syncing".to_string()
                } else {
                    format!("last sync {}", ago(st.last_ok))
                }
            );
            let unacked = state.overview.unacked;
            if unacked > 0 {
                let s = if unacked == 1 { "" } else { "s" };
                hint.push_str(&format!(" · {unacked} change{s} not synced"));
            }
            let mut text = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(ui::text(user, 16.0, 22.0, FontWeight::MEDIUM, p.ink))
                .child(ui::small(hint, p));
            if let Some(e) = &st.error {
                text = text.child(ui::error_text(e.message.clone(), p));
            }
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .min_h(px(64.0))
                    .child(text)
                    .child(
                        ui::button("sync-now", "Sync now", Btn::Default, Size::Sm, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |s, cx| s.sync_now(cx))
                            }),
                        ),
                    )
                    .child(
                        ui::button("sign-out", "Sign out", Btn::Ghost, Size::Sm, p)
                            .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))),
                    ),
            );
        } else {
            let mut buttons = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(220.0)).child(Input::new(&self.user)));
            buttons = if st.signing_in.is_some() {
                buttons
                    .child(ui::button_disabled("sign-in", "Signing in…", Size::Md, p))
                    .child(
                        ui::button("cancel-sign-in", "Cancel", Btn::Ghost, Size::Md, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |s, cx| s.cancel_sign_in(cx))
                            }),
                        ),
                    )
            } else {
                buttons.child(
                    ui::button("sign-in", "Sign in", Btn::Solid, Size::Md, p)
                        .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx))),
                )
            };
            let mut block = div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(ui::text("Not signed in", 16.0, 22.0, FontWeight::MEDIUM, p.ink))
                        .child(ui::small(
                            "Everything works offline on this computer. Sign in to sync with your other devices. A local server with the dev issuer signs you in with the name below.",
                            p,
                        )),
                )
                .child(buttons);
            match &st.prompt {
                Some(Prompt::DeviceCode { uri, code }) => {
                    block = block.child(
                        ui::small(format!("Open {uri} and enter the code {code}."), p)
                            .text_color(p.ink),
                    )
                }
                Some(Prompt::OpenUrl(_)) => {
                    block = block.child(ui::small("Continue in your browser…", p).text_color(p.ink))
                }
                None => {}
            }
            if let Some(e) = &st.sign_in_error {
                block = block.child(ui::error_text(e.clone(), p));
            }
            section = section.child(block);
        }
        match &self.account_result {
            Some(Ok(m)) => section.child(ui::meta(*m, p)),
            Some(Err(e)) => section.child(ui::error_text(e.clone(), p)),
            None => section,
        }
    }
}

/// The day start field: an hour from 0 to 23.
fn parse_hour(s: &str) -> Result<u8, String> {
    s.trim()
        .parse()
        .ok()
        .filter(|h| *h < 24)
        .ok_or_else(|| "The day start is an hour from 0 to 23.".to_string())
}

fn ago(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return "never".into() };
    let s = t.elapsed().map_or(0.0, |d| d.as_secs_f64());
    if s < 10.0 {
        "just now".into()
    } else {
        format!("{} ago", format::duration(s))
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let path = self.state.read(cx).account().store_path();
        let col = div()
            .child(ui::page_head("Settings", &p))
            .child(self.appearance(&p, cx))
            .child(self.study_day(&p, cx))
            .child(self.account(&p, cx))
            .child(
                ui::section("Storage", None, &p)
                    .child(ui::small(format!("Database: {}", path.display()), &p)),
            );
        div()
            .track_focus(&self.focus)
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(ui::page("settings", false, col))
    }
}
