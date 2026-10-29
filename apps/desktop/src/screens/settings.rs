//! Settings: theme, the study day (day start and time zone, one setting
//! for every device), server and sign-in, sync, and where the data lives.

use std::time::SystemTime;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::*;
use inza_core::Store;

use crate::account::{Account, ThemeChoice};
use crate::app::{InzaApp, page, page_head};
use crate::net::Prompt;
use crate::theme::Palette;
use crate::ui::{self, Btn, Size};

pub struct SettingsState {
    pub server: Entity<InputState>,
    pub user: Entity<InputState>,
    pub day_start: Entity<InputState>,
    pub timezone: Entity<InputState>,
    pub message: Option<String>,
    pub error: Option<String>,
}

fn local_timezone() -> Option<String> {
    iana_time_zone::get_timezone().ok()
}

impl SettingsState {
    pub fn new(acct: &Account, store: &Store, window: &mut Window, cx: &mut Context<InzaApp>) -> Self {
        let server = acct.server();
        let user = acct.cfg.user.clone().unwrap_or_else(|| "dev-user".into());
        let u = store.user_settings().ok();
        let day = u.as_ref().map_or(4, |u| u.settings.day_start_hour).to_string();
        let tz = u.map(|u| u.settings.timezone).unwrap_or_default();
        SettingsState {
            server: cx.new(|cx| InputState::new(window, cx).default_value(server)),
            user: cx.new(|cx| InputState::new(window, cx).default_value(user)),
            day_start: cx.new(|cx| InputState::new(window, cx).default_value(day)),
            timezone: cx.new(|cx| InputState::new(window, cx).default_value(tz)),
            message: None,
            error: None,
        }
    }

    /// Shows the stored study day (after a sync or on opening the screen).
    pub fn refresh_user(&mut self, store: &Store, window: &mut Window, cx: &mut Context<InzaApp>) {
        if let Ok(u) = store.user_settings() {
            let day = u.settings.day_start_hour.to_string();
            let tz = u.settings.timezone.clone();
            self.day_start.update(cx, |i, cx| i.set_value(day, window, cx));
            self.timezone.update(cx, |i, cx| i.set_value(tz, window, cx));
        }
    }
}

fn ago(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return "never".into() };
    let s = t.elapsed().map_or(0.0, |d| d.as_secs_f64());
    if s < 10.0 { "just now".into() } else { format!("{} ago", ui::fmt_secs(s)) }
}

impl InzaApp {
    fn save_study_day(&mut self, cx: &mut Context<Self>) {
        let day = self.settings.day_start.read(cx).value().trim().to_string();
        let tz = self.settings.timezone.read(cx).value().trim().to_string();
        let r = (|| -> Result<(), String> {
            let hour: u8 = day
                .parse()
                .ok()
                .filter(|h| *h < 24)
                .ok_or("The day start is an hour from 0 to 23.")?;
            let mut s = self.store.lock().unwrap();
            let mut u = s.user_settings().map_err(|e| e.to_string())?;
            u.settings.day_start_hour = hour;
            u.settings.timezone = tz.clone();
            s.set_user_settings(&u).map_err(|e| e.to_string())
        })();
        match r {
            Ok(()) => {
                self.settings.error = None;
                self.settings.message = Some("Saved. It syncs to your other devices.".into());
                self.changed(cx);
            }
            Err(e) => {
                self.settings.message = None;
                self.settings.error = Some(e);
            }
        }
        cx.notify();
    }

    fn save_server(&mut self, cx: &mut Context<Self>) {
        let url = self.settings.server.read(cx).value().trim().trim_end_matches('/').to_string();
        let mut a = self.acct.lock().unwrap();
        let changed = a.server() != url;
        a.cfg.server = (!url.is_empty()).then_some(url);
        if changed {
            // A token belongs to its server.
            a.sign_out();
        }
        let r = a.save();
        drop(a);
        self.settings.message = Some(match r {
            Ok(()) => "Server saved.".into(),
            Err(e) => e,
        });
        cx.notify();
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        self.save_server(cx);
        let user = self.settings.user.read(cx).value().trim().to_string();
        let user = if user.is_empty() { "dev-user".to_string() } else { user };
        self.sync_status.signing_in = true;
        self.sync_status.sign_in_error = None;
        if let Some(s) = &self.sync {
            s.sign_in(user);
        }
        cx.notify();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        let mut a = self.acct.lock().unwrap();
        a.sign_out();
        let _ = a.save();
        drop(a);
        self.sync_status = Default::default();
        cx.notify();
    }

    pub fn render_settings(&self, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut col = div().child(page_head("Settings", p));
        let theme = self.acct.lock().unwrap().cfg.theme;
        let choice = |c: ThemeChoice| {
            Box::new(cx.listener(move |this: &mut InzaApp, _: &ClickEvent, window, cx| this.set_theme(c, window, cx)))
                as ui::OnClick
        };
        col = col.child(
            ui::section("Appearance", None, p).child(setting_row(
                "Theme",
                "This computer only",
                ui::seg(
                    "theme",
                    vec![
                        ("Light".into(), theme == ThemeChoice::Light, choice(ThemeChoice::Light)),
                        ("Dark".into(), theme == ThemeChoice::Dark, choice(ThemeChoice::Dark)),
                        ("System".into(), theme == ThemeChoice::System, choice(ThemeChoice::System)),
                    ],
                    p,
                )
                .into_any_element(),
                p,
            )),
        );

        let here = local_timezone();
        let mut tz_row = div().flex().items_center().gap(px(8.0)).child(div().w(px(240.0)).child(Input::new(&self.settings.timezone)));
        if let Some(z) = here.clone() {
            tz_row = tz_row.child(ui::button("tz-here", "Use this computer's", Btn::Ghost, Size::Sm, p).on_click(
                cx.listener(move |this, _, window, cx| {
                    let z = z.clone();
                    this.settings.timezone.update(cx, |i, cx| i.set_value(z, window, cx));
                }),
            ));
        }
        let mut study_day = ui::section(
            "Study day",
            Some(ui::legend("one setting for all your devices", p).into_any_element()),
            p,
        )
        .child(setting_row(
            "Next day starts at",
            "Cards due “today” and burying use this hour. Default 4",
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().w(px(72.0)).child(Input::new(&self.settings.day_start)))
                .child(ui::small(":00", p))
                .into_any_element(),
            p,
        ))
        .child(setting_row(
            "Time zone",
            &format!("This computer: {}", here.unwrap_or_else(|| "unknown".into())),
            tz_row.into_any_element(),
            p,
        ))
        .child(
            div().flex().items_center().gap(px(12.0)).child(
                ui::button("save-day", "Save study day", Btn::Default, Size::Md, p)
                    .on_click(cx.listener(|this, _, _, cx| this.save_study_day(cx))),
            ),
        );
        if let Some(e) = &self.settings.error {
            study_day = study_day.child(ui::error_text(e.clone(), p));
        }
        col = col.child(study_day);

        // Account and sync.
        let acct = self.acct.lock().unwrap().clone();
        let st = &self.sync_status;
        let mut account = ui::section("Account and sync", None, p).child(setting_row(
            "Server",
            "The Inza server this computer syncs with",
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(280.0)).child(Input::new(&self.settings.server)))
                .child(
                    ui::button("save-server", "Save", Btn::Ghost, Size::Sm, p)
                        .on_click(cx.listener(|this, _, _, cx| this.save_server(cx))),
                )
                .into_any_element(),
            p,
        ));
        if acct.signed_in() {
            let mut hint = format!(
                "{} · {}",
                acct.cfg.account.clone().unwrap_or_else(|| "Signed in".into()),
                if st.syncing { "syncing".to_string() } else { format!("last sync {}", ago(st.last_ok)) }
            );
            if st.unacked > 0 {
                let s = if st.unacked == 1 { "" } else { "s" };
                hint.push_str(&format!(" · {} change{s} not synced", st.unacked));
            }
            let mut text = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(ui::text(acct.cfg.user.clone().unwrap_or_default(), 16.0, 22.0, FontWeight::MEDIUM, p.ink))
                .child(ui::small(hint, p));
            if let Some(e) = &st.error {
                text = text.child(ui::error_text(e.clone(), p));
            }
            account = account.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .min_h(px(64.0))
                    .child(text)
                    .child(
                        ui::button("sync-now", "Sync now", Btn::Default, Size::Sm, p)
                            .on_click(cx.listener(|this, _, _, cx| this.sync_now(cx))),
                    )
                    .child(
                        ui::button("sign-out", "Sign out", Btn::Ghost, Size::Sm, p)
                            .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))),
                    ),
            );
        } else {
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
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().w(px(220.0)).child(Input::new(&self.settings.user)))
                        .child(if st.signing_in {
                            ui::button_disabled("sign-in", "Signing in…", Size::Md, p)
                        } else {
                            ui::button("sign-in", "Sign in", Btn::Solid, Size::Md, p)
                                .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx)))
                        }),
                );
            match &st.prompt {
                Some(Prompt::DeviceCode { uri, code }) => {
                    block = block.child(ui::small(format!("Open {uri} and enter the code {code}."), p).text_color(p.ink))
                }
                Some(Prompt::OpenUrl(_)) => {
                    block = block.child(ui::small("Continue in your browser…", p).text_color(p.ink))
                }
                None => {}
            }
            if let Some(e) = &st.sign_in_error {
                block = block.child(ui::error_text(e.clone(), p));
            }
            account = account.child(block);
        }
        if let Some(m) = &self.settings.message {
            account = account.child(ui::meta(m.clone(), p));
        }
        col = col.child(account);

        col = col.child(
            ui::section("Storage", None, p).child(ui::small(
                format!("Database: {}", acct.store_path().display()),
                p,
            )),
        );
        page("settings", false, col)
    }
}

/// `.setting`: name and hint on the left, the control on the right.
fn setting_row(name: &str, hint: &str, control: AnyElement, p: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(16.0))
        .py(px(8.0))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(ui::text(name.to_string(), 16.0, 22.0, FontWeight::MEDIUM, p.ink))
                .child(ui::small(hint.to_string(), p)),
        )
        .child(control)
}
