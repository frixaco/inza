//! Deck options (the web app's deck page): the deck's preset (limits,
//! steps, retention, leeches, order, burying, autoplay), a preset of its
//! own when others share it, the FSRS optimizer, and export.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use inza_core::sched::{LeechAction, NewGatherOrder, ReviewMix, ReviewOrder};
use inza_core::{DeckEdit, DeckView as Deck, ExportOptions, PresetView, RecordStatus};

use crate::app::{Navigate, Route};
use crate::format;
use crate::lock;
use crate::state::{AppState, StateEvent};
use crate::theme::{AppTheme, Palette};
use crate::ui::{self, Btn, OnClick, Size};

const GATHER: [(NewGatherOrder, &str); 5] = [
    (NewGatherOrder::Deck, "Deck, then position"),
    (NewGatherOrder::PositionAscending, "Position"),
    (NewGatherOrder::PositionDescending, "Position, latest first"),
    (NewGatherOrder::RandomNotes, "Random notes"),
    (NewGatherOrder::RandomCards, "Random cards"),
];

const REVIEW_ORDER: [(ReviewOrder, &str); 5] = [
    (ReviewOrder::DueThenRandom, "Due date, then random"),
    (ReviewOrder::IntervalsAscending, "Shortest interval first"),
    (ReviewOrder::IntervalsDescending, "Longest interval first"),
    (
        ReviewOrder::RetrievabilityAscending,
        "Lowest retrievability first",
    ),
    (ReviewOrder::Random, "Random"),
];

const MIX: [(ReviewMix, &str); 3] = [
    (ReviewMix::MixWithReviews, "Mix with reviews"),
    (ReviewMix::AfterReviews, "After reviews"),
    (ReviewMix::BeforeReviews, "Before reviews"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Gather,
    ReviewOrder,
    Mix,
}

/// The text fields of the preset.
struct Fields {
    new_per_day: Entity<InputState>,
    reviews_per_day: Entity<InputState>,
    learning_steps: Entity<InputState>,
    relearning_steps: Entity<InputState>,
    retention: Entity<InputState>,
    max_interval: Entity<InputState>,
    leech_threshold: Entity<InputState>,
}

pub struct DeckView {
    state: Entity<AppState>,
    focus: FocusHandle,
    id: String,
    deck: Option<Deck>,
    /// Other live decks on the same preset.
    shared_with: Vec<String>,
    /// The preset as edited; the text fields hold the rest.
    preset: Option<PresetView>,
    fields: Fields,
    menu: Option<Menu>,
    error: Option<String>,
    /// Edits since the form was loaded.
    dirty: bool,
    /// The last save succeeded and nothing changed since.
    saved: bool,
    optimize: Option<String>,
    include_personal: bool,
    export: Option<Result<String, String>>,
    task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl DeckView {
    pub fn new(
        state: Entity<AppState>,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = || cx.new(|cx| InputState::new(window, cx));
        let fields = Fields {
            new_per_day: input(),
            reviews_per_day: input(),
            learning_steps: input(),
            relearning_steps: input(),
            retention: input(),
            max_interval: input(),
            leech_threshold: input(),
        };
        let mut subs =
            vec![
                cx.subscribe_in(&state, window, |this, _, ev: &StateEvent, window, cx| {
                    // A sync can change the preset; the learner's unsaved edits
                    // win until they save or leave.
                    if matches!(ev, StateEvent::Synced) && !this.dirty {
                        this.load(window, cx);
                    }
                }),
            ];
        // `set_value` does not emit `Change`, so only typing marks an edit.
        for input in [
            &fields.new_per_day,
            &fields.reviews_per_day,
            &fields.learning_steps,
            &fields.relearning_steps,
            &fields.retention,
            &fields.max_interval,
            &fields.leech_threshold,
        ] {
            subs.push(cx.subscribe(input, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.dirty = true;
                    this.saved = false;
                    cx.notify();
                }
            }));
        }
        let mut view = DeckView {
            state,
            focus: cx.focus_handle(),
            id: id.to_string(),
            deck: None,
            shared_with: Vec::new(),
            preset: None,
            fields,
            menu: None,
            error: None,
            dirty: false,
            saved: false,
            optimize: None,
            include_personal: false,
            export: None,
            task: None,
            _subs: subs,
        };
        view.load(window, cx);
        view
    }

    #[cfg(test)]
    pub fn new_per_day_input(&self) -> Entity<InputState> {
        self.fields.new_per_day.clone()
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Reads the deck and its preset into the form.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let r = (|| -> inza_core::Result<(Deck, Vec<String>, PresetView)> {
            let s = self.state.read(cx).store();
            let deck = s.deck(&self.id)?;
            let shared_with = s
                .decks()?
                .into_iter()
                .filter(|d| {
                    d.id != deck.id && d.status == RecordStatus::Live && d.preset == deck.preset
                })
                .map(|d| d.title)
                .collect();
            let preset = s.deck_preset(&self.id)?;
            Ok((deck, shared_with, preset))
        })();
        let (deck, shared_with, preset) = match r {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(self.state.read(cx).problem("open the deck", &e));
                return cx.notify();
            }
        };
        let s = &preset.preset;
        let f = &self.fields;
        let values = [
            (&f.new_per_day, s.new_per_day.to_string()),
            (&f.reviews_per_day, s.reviews_per_day.to_string()),
            (&f.learning_steps, steps_text(&s.learning_steps_mins)),
            (&f.relearning_steps, steps_text(&s.relearning_steps_mins)),
            (&f.retention, format!("{:.2}", s.desired_retention)),
            (&f.max_interval, s.maximum_interval_days.to_string()),
            (&f.leech_threshold, s.leech_threshold.to_string()),
        ];
        for (input, v) in values {
            input.update(cx, |i, cx| i.set_value(v, window, cx));
        }
        self.deck = Some(deck);
        self.shared_with = shared_with;
        self.preset = Some(preset);
        cx.notify();
    }

    /// Changes a value that has no text field.
    fn edit(&mut self, f: impl FnOnce(&mut PresetView), cx: &mut Context<Self>) {
        if let Some(p) = &mut self.preset {
            f(p);
        }
        self.menu = None;
        self.dirty = true;
        self.saved = false;
        cx.notify();
    }

    /// The preset with the text fields applied.
    fn read_form(&self, cx: &App) -> Result<PresetView, String> {
        let mut p = self.preset.clone().ok_or("The deck could not be read.")?;
        let f = &self.fields;
        let text = |i: &Entity<InputState>| i.read(cx).value().trim().to_string();
        let s = &mut p.preset;
        s.new_per_day = parse_in(&text(&f.new_per_day), 0, 9999, "New cards per day")?;
        s.reviews_per_day = parse_in(
            &text(&f.reviews_per_day),
            0,
            9999,
            "Maximum reviews per day",
        )?;
        s.learning_steps_mins = parse_steps(&text(&f.learning_steps))?;
        s.relearning_steps_mins = parse_steps(&text(&f.relearning_steps))?;
        s.maximum_interval_days = parse_in(&text(&f.max_interval), 1, 36500, "Maximum interval")?;
        s.leech_threshold = parse_in(&text(&f.leech_threshold), 0, 99, "Leech threshold")?;
        s.desired_retention = text(&f.retention)
            .parse::<f32>()
            .ok()
            .filter(|r| (0.7..=0.99).contains(r))
            .map(|r| (r * 100.0).round() / 100.0)
            .ok_or("Desired retention is a number from 0.70 to 0.99.")?;
        Ok(p)
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let r = self.read_form(cx).and_then(|p| {
            self.state
                .read(cx)
                .store()
                .set_preset(&p)
                .map_err(|e| self.state.read(cx).problem("save the options", &e))
        });
        match r {
            Ok(()) => {
                self.state.update(cx, |s, cx| s.changed(cx));
                self.load(window, cx);
                self.error = None;
                self.dirty = false;
                self.saved = true;
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// Gives this deck a preset of its own, starting from the values shown.
    fn separate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(deck) = &self.deck else { return };
        let r = self.read_form(cx).and_then(|mut p| {
            // Record IDs cannot contain `:` (DECK §5).
            p.id = format!("deck-{}", deck.id);
            p.name = deck.title.clone();
            let mut s = self.state.read(cx).store();
            s.set_preset(&p)
                .and_then(|()| {
                    s.edit_deck(
                        &deck.id,
                        &DeckEdit {
                            preset: Some(p.id.clone()),
                            ..DeckEdit::default()
                        },
                    )
                })
                .map_err(|e| {
                    self.state
                        .read(cx)
                        .problem("give the deck its own options", &e)
                })
        });
        match r {
            Ok(()) => {
                self.state.update(cx, |s, cx| s.changed(cx));
                self.load(window, cx);
                self.error = None;
                self.dirty = false;
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// Trains FSRS parameters on this preset's reviews, off the main thread.
    fn optimize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preset) = self.preset.as_ref().map(|p| p.id.clone()) else {
            return;
        };
        let store = self.state.read(cx).store_handle();
        self.optimize = Some("Optimizing…".into());
        cx.notify();
        let run = cx
            .background_executor()
            .spawn(async move { lock(&store).optimize(&preset) });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let r = run.await;
            this.update(cx, |this, cx| {
                if let (Ok(r), Some(p)) = (&r, &mut this.preset) {
                    p.preset.fsrs_parameters = r.parameters.clone();
                }
                this.optimize = Some(match r {
                    Ok(r) if r.improved => format!(
                        "New parameters from {} reviews (log loss {:.3} → {:.3}).",
                        format::number(r.review_count),
                        r.log_loss_before,
                        r.log_loss_after
                    ),
                    Ok(r) => format!(
                        "Kept the parameters: {} reviews did not improve them.",
                        format::number(r.review_count)
                    ),
                    Err(e) => e.to_string(),
                });
                this.state.update(cx, |s, cx| s.changed(cx));
                cx.notify();
            })
            .ok();
        }));
    }

    /// Asks where to save, then writes the deck package ZIP.
    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(deck) = &self.deck else { return };
        let name = format!(
            "{}.zip",
            file_stem(deck.package_id.as_deref().unwrap_or(&deck.id))
        );
        let dir = directories::UserDirs::new()
            .and_then(|u| u.download_dir().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let path = cx.prompt_for_new_path(&dir, Some(&name));
        let (connect, id) = (self.state.read(cx).connect(), deck.id.clone());
        let opts = ExportOptions {
            include_personal: self.include_personal,
        };
        self.export = None;
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let write = cx
                .background_executor()
                .spawn(async move { export_to(&connect()?, &id, &opts, &path).map(|()| path) });
            let r = write
                .await
                .map_err(|e| format!("Inza could not export the deck: {e}"));
            this.update(cx, |this, cx| {
                this.export = Some(r.map(|p| format!("Saved to {}.", p.display())));
                cx.notify();
            })
            .ok();
        }));
    }

    fn select<T: Copy + PartialEq + 'static>(
        &self,
        menu: Menu,
        options: &[(T, &'static str)],
        value: T,
        set: fn(&mut PresetView, T),
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let label = options
            .iter()
            .find(|(v, _)| *v == value)
            .map_or("", |(_, l)| *l);
        let items = options
            .iter()
            .map(|&(v, l)| {
                let handler: OnClick = Box::new(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.edit(|p| set(p, v), cx)),
                );
                (SharedString::from(l), v == value, handler)
            })
            .collect();
        let id = match menu {
            Menu::Gather => "gather",
            Menu::ReviewOrder => "review-order",
            Menu::Mix => "mix",
        };
        ui::select(
            id,
            label,
            240.0,
            self.menu == Some(menu),
            Rc::new(cx.listener(move |this, open: &bool, _, cx| {
                this.menu = open.then_some(menu);
                cx.notify();
            })),
            items,
            p,
        )
    }

    fn switch(
        &self,
        id: &'static str,
        on: bool,
        set: fn(&mut PresetView, bool),
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        ui::switch(id, on, p)
            .on_click(cx.listener(move |this, _, _, cx| this.edit(|p| set(p, !on), cx)))
    }

    fn options(&self, preset: &PresetView, p: &Palette, cx: &mut Context<Self>) -> Div {
        let s = &preset.preset;
        let f = &self.fields;
        let num = |input: &Entity<InputState>, width: f32, unit: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().w(px(width)).child(Input::new(input)))
                .when(!unit.is_empty(), |d| d.child(ui::small(unit, p)))
        };
        let row = |name: &'static str, hint: Option<&'static str>, control: AnyElement| {
            ui::setting_row(name, hint.map(SharedString::from), control, p)
        };
        let leech = ui::seg(
            "leech-action",
            [
                (LeechAction::Tag, "Tag only"),
                (LeechAction::Suspend, "Suspend"),
            ]
            .into_iter()
            .map(|(a, l)| {
                let h: OnClick = Box::new(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.edit(|p| p.preset.leech_action = a, cx)
                }));
                (SharedString::from(l), s.leech_action == a, h)
            })
            .collect(),
            p,
        );
        let mut meta = format!("Preset “{}”", preset.name);
        if !self.shared_with.is_empty() {
            meta.push_str(&format!(", shared with {}", self.shared_with.join(", ")));
        }
        let mut section = ui::section("Options", Some(ui::legend(meta, p).into_any_element()), p);
        if !self.shared_with.is_empty() {
            section = section.child(
                ui::notice(None, p)
                    .items_center()
                    .child(
                        ui::small("Changes apply to every deck that uses this preset.", p)
                            .text_color(p.ink)
                            .flex_1(),
                    )
                    .child(
                        ui::button(
                            "separate",
                            "Separate options for this deck",
                            Btn::Default,
                            Size::Sm,
                            p,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.separate(window, cx))),
                    ),
            );
        }
        let mut save = div().flex().items_center().gap(px(12.0)).child(
            ui::button("save", "Save options", Btn::Solid, Size::Md, p)
                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
        );
        if self.saved {
            save = save.child(ui::meta("Saved", p).text_color(p.good_ink));
        }
        let rows = vec![
            row(
                "New cards per day",
                None,
                num(&f.new_per_day, 80.0, "/ day").into_any_element(),
            ),
            row(
                "Maximum reviews per day",
                None,
                num(&f.reviews_per_day, 80.0, "/ day").into_any_element(),
            ),
            row(
                "Learning steps",
                Some("Minutes, separated by spaces"),
                num(&f.learning_steps, 160.0, "").into_any_element(),
            ),
            row(
                "Relearning steps",
                Some("Minutes, separated by spaces"),
                num(&f.relearning_steps, 160.0, "").into_any_element(),
            ),
            row(
                "Desired retention",
                Some("0.70 to 0.99. Higher means more reviews"),
                num(&f.retention, 80.0, "").into_any_element(),
            ),
            row(
                "Maximum interval",
                None,
                num(&f.max_interval, 80.0, "days").into_any_element(),
            ),
            row(
                "Leech threshold",
                Some("Lapses; 0 turns leech detection off"),
                num(&f.leech_threshold, 80.0, "lapses").into_any_element(),
            ),
            row("Leech action", None, leech.into_any_element()),
            row(
                "New card order",
                None,
                self.select(
                    Menu::Gather,
                    &GATHER,
                    s.order.new_gather,
                    |p, v| p.preset.order.new_gather = v,
                    p,
                    cx,
                )
                .into_any_element(),
            ),
            row(
                "Review order",
                None,
                self.select(
                    Menu::ReviewOrder,
                    &REVIEW_ORDER,
                    s.order.review_order,
                    |p, v| p.preset.order.review_order = v,
                    p,
                    cx,
                )
                .into_any_element(),
            ),
            row(
                "New cards and reviews",
                None,
                self.select(
                    Menu::Mix,
                    &MIX,
                    s.order.new_review_mix,
                    |p, v| p.preset.order.new_review_mix = v,
                    p,
                    cx,
                )
                .into_any_element(),
            ),
            row(
                "Bury new siblings",
                Some("New cards of the same note wait until tomorrow"),
                self.switch("bury-new", s.bury_new, |p, v| p.preset.bury_new = v, p, cx)
                    .into_any_element(),
            ),
            row(
                "Bury review siblings",
                Some("Review cards of the same note wait until tomorrow"),
                self.switch(
                    "bury-reviews",
                    s.bury_reviews,
                    |p, v| p.preset.bury_reviews = v,
                    p,
                    cx,
                )
                .into_any_element(),
            ),
            row(
                "Bury interday learning siblings",
                None,
                self.switch(
                    "bury-learning",
                    s.bury_interday_learning,
                    |p, v| p.preset.bury_interday_learning = v,
                    p,
                    cx,
                )
                .into_any_element(),
            ),
            row(
                "Autoplay audio and video",
                Some("Replay with R"),
                self.switch("autoplay", preset.autoplay, |p, v| p.autoplay = v, p, cx)
                    .into_any_element(),
            ),
        ];
        section
            .child(ui::settings(rows, p))
            .when_some(self.error.clone(), |d, e| d.child(ui::error_text(e, p)))
            .child(save)
    }

    fn fsrs(&self, preset: &PresetView, p: &Palette, cx: &mut Context<Self>) -> Div {
        let optimized = !preset.preset.fsrs_parameters.is_empty();
        let busy = self.optimize.as_deref() == Some("Optimizing…");
        let button = if busy {
            ui::button_disabled("optimize", "Optimize", Size::Md, p)
        } else {
            ui::button("optimize", "Optimize", Btn::Default, Size::Md, p)
                .on_click(cx.listener(|this, _, window, cx| this.optimize(window, cx)))
        };
        ui::section(
            "FSRS parameters",
            Some(ui::legend(if optimized { "optimized" } else { "defaults" }, p).into_any_element()),
            p,
        )
        .child(ui::small(
            "The optimizer learns from this preset's review history on this device; sync carries the result to your other devices.",
            p,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(button)
                .when_some(self.optimize.clone(), |d, m| d.child(ui::small(m, p))),
        )
    }

    fn export_section(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let on = self.include_personal;
        let mut row = div().flex().items_center().gap(px(12.0)).child(
            ui::button("export", "Export ZIP", Btn::Default, Size::Md, p)
                .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
        );
        match &self.export {
            Some(Ok(m)) => row = row.child(ui::small(m.clone(), p)),
            Some(Err(e)) => row = row.child(ui::error_text(e.clone(), p)),
            None => {}
        }
        ui::section(
            "Export",
            Some(ui::legend("a deck package with every ID kept", p).into_any_element()),
            p,
        )
        .child(ui::settings(
            [ui::setting_row(
                "Include personal notes",
                Some("Your personal field is left out unless you choose it".into()),
                ui::switch("personal", on, p).on_click(cx.listener(move |this, _, _, cx| {
                    this.include_personal = !on;
                    cx.notify();
                })),
                p,
            )],
            p,
        ))
        .child(row)
    }
}

/// "1 10" for `[1.0, 10.0]`.
fn steps_text(steps: &[f32]) -> String {
    steps
        .iter()
        .map(|s| ((s * 100.0).round() / 100.0).to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Learning steps: minutes greater than 0, separated by spaces or commas.
fn parse_steps(s: &str) -> Result<Vec<f32>, String> {
    s.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .map(|t| t.parse::<f32>().ok().filter(|m| *m > 0.0 && m.is_finite()))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| {
            "Steps are minutes greater than 0, separated by spaces, such as “1 10”.".into()
        })
}

fn parse_in(s: &str, min: u32, max: u32, name: &str) -> Result<u32, String> {
    s.parse()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("{name} is a whole number from {min} to {max}."))
}

/// A file name from a deck ID: anything but word characters, dots, and
/// hyphens becomes a hyphen.
fn file_stem(id: &str) -> String {
    let mut out = String::new();
    for c in id.chars() {
        if c.is_alphanumeric() || matches!(c, '_' | '.' | '-') {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out
}

impl Focusable for DeckView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DeckView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let p = &p;
        let title = self
            .deck
            .as_ref()
            .map_or_else(|| self.id.clone(), |d| d.title.clone());
        let study = Navigate(Route::Study(Some(self.id.clone())));
        let stats = Navigate(Route::Stats(Some(self.id.clone())));
        let mut col = div().child(
            ui::page_head(title, p)
                .child(
                    ui::button("study", "Study", Btn::Ghost, Size::Md, p).on_click(
                        move |_, window, cx| window.dispatch_action(study.boxed_clone(), cx),
                    ),
                )
                .child(
                    ui::button("stats", "Stats", Btn::Ghost, Size::Md, p).on_click(
                        move |_, window, cx| window.dispatch_action(stats.boxed_clone(), cx),
                    ),
                ),
        );
        match self.preset.clone() {
            Some(preset) => {
                col = col
                    .child(self.options(&preset, p, cx))
                    .child(self.fsrs(&preset, p, cx))
                    .child(self.export_section(p, cx));
            }
            None => {
                if let Some(e) = &self.error {
                    col = col.child(ui::error_notice(e.clone(), p));
                }
            }
        }
        ui::page("deck", col).track_focus(&self.focus)
    }
}

/// Writes a deck's package ZIP at `path`, streaming each media file from
/// the store, so a large deck is never in memory as a whole. It goes to a
/// hidden file beside `path` first and is renamed into place: a full disk
/// or a quit in the middle leaves no cut ZIP at `path`, and a file the
/// learner chose to replace stays whole until the new one is complete.
///
/// `store` is a connection of its own: the export reads in one read
/// transaction for as long as the disk takes, and the app's connection
/// stays free for study meanwhile (WAL).
pub fn export_to(
    store: &inza_core::Store,
    deck_id: &str,
    opts: &ExportOptions,
    path: &Path,
) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // A name nobody can guess, created only if nothing is there: in a
    // shared folder another user could else plant a link at it and have
    // the export write over a file of the learner.
    let mut r = [0u8; 8];
    getrandom::fill(&mut r).map_err(|e| e.to_string())?;
    let tmp = path.with_file_name(format!(
        ".{name}.inza-export-{:016x}",
        u64::from_le_bytes(r)
    ));
    let file = std::fs::File::create_new(&tmp).map_err(|e| format!("{}: {e}", path.display()))?;
    let write = || -> Result<(), String> {
        let mut out = std::io::BufWriter::new(file);
        store
            .export_zip_to(deck_id, opts, &mut out)
            .map_err(|e| match e {
                inza_core::Error::Io(e) => format!("{}: {e}", path.display()),
                e => e.to_string(),
            })?;
        out.into_inner()
            .map_err(|e| e.into_error())
            .and_then(|f| f.sync_all())
            .and_then(|()| std::fs::rename(&tmp, path))
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::{file_stem, parse_steps, steps_text};

    #[test]
    fn steps_read_back_as_written() {
        assert_eq!(parse_steps("1 10"), Ok(vec![1.0, 10.0]));
        assert_eq!(parse_steps(" 1.5,  30 ,1440 "), Ok(vec![1.5, 30.0, 1440.0]));
        assert_eq!(parse_steps(""), Ok(vec![]));
        assert!(parse_steps("1 0").is_err());
        assert!(parse_steps("1 -5").is_err());
        assert!(parse_steps("1 ten").is_err());
        assert!(parse_steps("NaN").is_err());
        assert_eq!(steps_text(&[1.0, 10.0]), "1 10");
        assert_eq!(steps_text(&[0.333_33, 1440.0]), "0.33 1440");
    }

    /// An export into a shared folder (such as /tmp): another user who
    /// plants a link at the temporary name cannot make the export write
    /// over a file of the learner. The ZIP still arrives.
    #[cfg(unix)]
    #[test]
    fn an_export_does_not_follow_a_planted_link() {
        let dir = crate::tests::TempDir::new();
        let acct = crate::account::Account::open(dir.0.join("account")).unwrap();
        let mut store = acct.open_store().unwrap();
        let pkg = crate::tests::plain_deck("t/d", "D", "d", 3).write(&dir.0.join("p"));
        let prepared = inza_core::import::prepare_path(pkg).unwrap();
        store.apply_import(&prepared, &Default::default()).unwrap();
        let shared = dir.0.join("shared");
        std::fs::create_dir(&shared).unwrap();
        let victim = dir.0.join("victim");
        std::fs::write(&victim, "keep").unwrap();
        let out = shared.join("d.zip");
        let planted = shared.join(format!(".d.zip.inza-export-{}", std::process::id()));
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        super::export_to(&store, "t/d", &Default::default(), &out).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        assert!(inza_core::import::prepare_path(&out).is_ok());
        let left: Vec<_> = std::fs::read_dir(&shared)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 2, "the ZIP and the planted link: {left:?}");
    }

    #[test]
    fn export_names_keep_word_characters() {
        assert_eq!(file_stem("jp.kanji-n5"), "jp.kanji-n5");
        assert_eq!(file_stem("a b/c::d"), "a-b-c-d");
    }
}
