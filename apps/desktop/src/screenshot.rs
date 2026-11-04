//! `--screenshot <dir>`: renders every fixture side offscreen with GPUI's
//! headless renderer (Metal on macOS, WGPU on Linux), with no window on
//! screen and no screen-recording permission.
//!
//! `--screenshot-app <dir>` renders the app screens instead, on a fresh
//! account in a temporary directory with the DECK_DESIGN §13 example
//! (crates/deck/tests/fixtures/kaishi) imported:
//!   <dir>/app/<screen>__<light|dark>.png   (1180×880)
//!
//! Output, for the shared screenshot comparison:
//!   <dir>/<light|dark>/<fixture>__<variant or "default">__<front|back>.png
//!     one card, 560 px wide, on the page ground with a 16 px margin
//!   <dir>/gallery/<fixture>__<light|dark>.png
//!     the gallery window (1440×900) with the answer shown

use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use gpui_kit::*;
use inza_render::{Card, Side};

use crate::card::{self, Ctx};
use crate::fixtures::{self, Fixture};
use crate::gallery::Gallery;
use crate::theme::{self, AppTheme};

const CARD_WIDTH: f32 = 560.0;
const MARGIN: f32 = 16.0;
const STAGE_HEIGHT: f32 = 2400.0;

/// Fixtures shown in the gallery shots.
const GALLERY: [&str; 6] = [
    "02-kaishi-watashi",
    "06-rust-borrow-scope",
    "07-knee-ligaments",
    "09-nested-inline-styles",
    "12-tables",
    "15-math",
];

struct CardShot {
    title: String,
    card: Card,
    comparisons: HashMap<u32, inza_render::TypedComparison>,
    height: Rc<Cell<f32>>,
}

impl Render for CardShot {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let ctx = Ctx {
            comparisons: self.comparisons.clone(),
            ..Ctx::plain(p, CARD_WIDTH - 50.0)
        };
        let height = self.height.clone();
        div().size_full().bg(p.bg).p(px(MARGIN)).child(
            div()
                .relative()
                .w(px(CARD_WIDTH))
                .child(card::chrome(
                    self.title.clone(),
                    &self.card,
                    card::face(&self.card, &ctx),
                    &p,
                ))
                .child(
                    canvas(
                        move |b, _, _| height.set(f32::from(b.size.height)),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                ),
        )
    }
}

/// A headless app with GPUI Kit and the app's fonts loaded.
pub(crate) fn headless() -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_headless::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_headless::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::load_fonts(cx);
    });
    cx
}

pub(crate) fn window_options(width: f32, height: f32) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: Default::default(),
            size: size(px(width), px(height)),
        })),
        focus: false,
        show: false,
        ..Default::default()
    }
}

pub fn run(dir: &Path) -> Result<()> {
    let fixtures = Rc::new(fixtures::load());
    anyhow::ensure!(
        !fixtures.is_empty(),
        "no fixtures in {}",
        fixtures::fixtures_dir().display()
    );
    let mut cx = headless();
    let mut count = 0;
    for dark in [false, true] {
        let scheme = if dark { "dark" } else { "light" };
        cx.update(|cx| AppTheme::set(dark, cx));
        let folder = dir.join(scheme);
        std::fs::create_dir_all(&folder).with_context(|| folder.display().to_string())?;
        for fixture in fixtures.iter() {
            for variant in &fixture.variants {
                for side in [Side::Front, Side::Back] {
                    let file = folder.join(format!(
                        "{}__{}__{}.png",
                        fixture.name,
                        if variant.is_empty() {
                            "default"
                        } else {
                            variant
                        },
                        if side == Side::Front { "front" } else { "back" },
                    ));
                    shoot_card(&mut cx, fixture, variant, side, &file)?;
                    count += 1;
                }
            }
        }
        let gallery_dir = dir.join("gallery");
        std::fs::create_dir_all(&gallery_dir)?;
        for name in GALLERY {
            let Some(index) = fixtures.iter().position(|f| f.name == name) else {
                continue;
            };
            let fixtures = fixtures.clone();
            let handle = open(&mut cx, 1440.0, 900.0, move |window, cx| {
                cx.new(|cx| Gallery::new(fixtures, index, true, window, cx))
            })?;
            let image = cx.capture_screenshot(handle)?;
            image.save(gallery_dir.join(format!("{name}__{scheme}.png")))?;
            close(&mut cx, handle);
            count += 1;
        }
    }
    println!(
        "inza-desktop: wrote {count} screenshots to {}",
        dir.display()
    );
    Ok(())
}

fn open<V: Render + 'static>(
    cx: &mut HeadlessAppContext,
    width: f32,
    height: f32,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> Result<AnyWindowHandle> {
    let (handle, _) =
        cx.update(|cx| gpui_kit::open_window(window_options(width, height), cx, build))?;
    // Two frames: the first lays out and measures, the second settles.
    for _ in 0..2 {
        cx.update_window(handle, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })?;
    }
    Ok(handle)
}

fn close(cx: &mut HeadlessAppContext, handle: AnyWindowHandle) {
    let _ = cx.update_window(handle, |_, window, _| window.remove_window());
}

fn shoot_card(
    cx: &mut HeadlessAppContext,
    fixture: &Fixture,
    variant: &str,
    side: Side,
    file: &Path,
) -> Result<()> {
    let card = fixture
        .render(variant, side)
        .with_context(|| format!("{} {variant:?} does not render", fixture.name))?;
    let comparisons = fixtures::comparisons(&card, &HashMap::new());
    let height = Rc::new(Cell::new(0.0));
    let title = format!(
        "{} · {}",
        fixture.name,
        if variant.is_empty() {
            "default"
        } else {
            variant
        }
    );
    let shot = CardShot {
        title,
        card,
        comparisons,
        height: height.clone(),
    };
    let handle = open(cx, CARD_WIDTH + MARGIN * 2.0, STAGE_HEIGHT, move |_, cx| {
        cx.new(|_| shot)
    })?;
    let image = cx.capture_screenshot(handle)?;
    close(cx, handle);
    let scale = image.width() as f32 / (CARD_WIDTH + MARGIN * 2.0);
    let crop = (((height.get() + MARGIN * 2.0) * scale).ceil() as u32).min(image.height());
    let cropped = image::imageops::crop_imm(&image, 0, 0, image.width(), crop).to_image();
    cropped
        .save(file)
        .with_context(|| file.display().to_string())?;
    Ok(())
}

// ---- app screens ----

/// The DECK_DESIGN §13 example package in this checkout.
pub fn kaishi_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/deck/tests/fixtures/kaishi")
}

pub(crate) fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

fn settle(cx: &mut HeadlessAppContext, handle: AnyWindowHandle) -> Result<()> {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })?;
    }
    Ok(())
}

pub fn run_app(dir: &Path) -> Result<()> {
    use inza_core::sched::Grade;

    use crate::account::{Account, ThemeChoice};
    use crate::app::{InzaApp, Route, TogglePalette};
    use crate::screens::study::StudyView;
    use crate::state::AppState;

    let tmp = std::env::temp_dir().join(format!("inza-desktop-shots-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let acct = Account::open(tmp.join("account")).map_err(anyhow::Error::msg)?;
    let mut store = acct.open_store().map_err(anyhow::Error::msg)?;
    // The example's image is a 4×3 placeholder; draw a real picture in its
    // place, so the shots show a decoded image at its natural size.
    let v1 = tmp.join("kaishi");
    copy_dir(&kaishi_dir(), &v1)?;
    std::fs::write(
        v1.join("assets/images/jikosyoukai_man.webp"),
        demo_picture()?,
    )?;
    let prepared = inza_core::import::prepare_path(&v1)?;
    store.apply_import(&prepared, &Default::default())?;
    // A learner edit, then an updated package that changes the same field
    // and drops a note: the preview shows a conflict and a missing note.
    let key = "example/kaishi:oxygen";
    let mut note = store.note(key)?.note;
    if let inza_core::deck::NoteBody::PromptResponse(pr) = &mut note.body {
        pr.answer = vec![inza_core::deck::Part::html("O (oxygen)")];
    }
    store.edit_note(key, note, &Default::default(), &Default::default())?;
    let pkg = tmp.join("kaishi-v2");
    copy_dir(&v1, &pkg)?;
    let notes = pkg.join("notes/0001-0250.yaml");
    let yaml =
        std::fs::read_to_string(&notes)?.replace("answer: O}", "answer: O₂ (the element is O)}");
    let cut = yaml.find("  # A typed answer").unwrap_or(yaml.len());
    std::fs::write(&notes, &yaml[..cut])?;

    // An open sync issue: the same answer changed on two devices.
    {
        use crate::screens::conflicts::{make_conflict, set_answer};
        let key = "example/kaishi:de-tisch";
        make_conflict(
            &mut store,
            |o| set_answer(o, key, "der Tisch (m.)"),
            |s| set_answer(s, key, "der Tisch, die Tische"),
        );
    }
    let mut cx = headless();
    let state = cx.update(|cx| cx.new(|cx| AppState::new(store, acct, false, cx)));
    let out = dir.join("app");
    std::fs::create_dir_all(&out)?;
    let mut count = 0;
    for dark in [false, true] {
        let scheme = if dark { "dark" } else { "light" };
        let theme = if dark {
            ThemeChoice::Dark
        } else {
            ThemeChoice::Light
        };
        cx.update(|cx| {
            state.update(cx, |s, cx| s.set_theme(theme, cx)).ok();
            AppTheme::set(dark, cx);
        });
        let slot: Rc<std::cell::RefCell<Option<Entity<InzaApp>>>> = Default::default();
        let (state2, slot2) = (state.clone(), slot.clone());
        let handle = open(&mut cx, 1180.0, 880.0, move |window, cx| {
            let e = cx.new(|cx| InzaApp::new(state2, window, cx));
            *slot2.borrow_mut() = Some(e.clone());
            e
        })?;
        let app = slot.borrow().clone().context("no app view")?;
        type Step<'a> = &'a dyn Fn(&mut InzaApp, &mut Window, &mut Context<InzaApp>);
        let mut shoot = |cx: &mut HeadlessAppContext, name: &str, f: Step| -> Result<()> {
            cx.update_window(handle, |_, window, cx| {
                app.update(cx, |a, cx| f(a, window, cx))
            })?;
            settle(cx, handle)?;
            let image = cx.capture_screenshot(handle)?;
            image.save(out.join(format!("{name}__{scheme}.png")))?;
            count += 1;
            Ok(())
        };
        let study = |f: fn(&mut StudyView, &mut Window, &mut Context<StudyView>)| {
            move |a: &mut InzaApp, w: &mut Window, cx: &mut Context<InzaApp>| {
                if let Some(s) = a.study().cloned() {
                    s.update(cx, |s, cx| f(s, w, cx));
                }
            }
        };
        shoot(&mut cx, "decks", &|a, w, cx| {
            a.navigate(Route::Decks, w, cx)
        })?;
        shoot(&mut cx, "palette", &|_, w, cx| {
            w.dispatch_action(Box::new(TogglePalette), cx)
        })?;
        // The palette closes; Tab twice: the focus ring on Study all.
        shoot(&mut cx, "decks-focus", &|_, w, cx| {
            w.dispatch_action(Box::new(TogglePalette), cx);
            // After this update: a key dispatch updates the app.
            let window = w.window_handle();
            cx.defer(move |cx| {
                for _ in 0..2 {
                    let tab = Keystroke::parse("tab").expect("a key");
                    window
                        .update(cx, |_, w, cx| w.dispatch_keystroke(tab, cx))
                        .ok();
                }
            });
        })?;
        shoot(&mut cx, "study-front", &|a, w, cx| {
            a.navigate(Route::Study(Some("example/kaishi".into())), w, cx)
        })?;
        // The second card of the queue has the image and audio on its back.
        shoot(&mut cx, "study-back", &study(|s, w, cx| s.reveal(w, cx)))?;
        shoot(
            &mut cx,
            "study-next-front",
            &study(|s, w, cx| s.answer(Grade::Good, w, cx)),
        )?;
        shoot(
            &mut cx,
            "study-next-back",
            &study(|s, w, cx| s.reveal(w, cx)),
        )?;
        shoot(&mut cx, "study-undo", &study(|s, w, cx| s.undo(w, cx)))?;
        shoot(&mut cx, "study-palette", &|_, w, cx| {
            w.dispatch_action(Box::new(TogglePalette), cx)
        })?;
        shoot(&mut cx, "edit", &|a, w, cx| {
            w.dispatch_action(Box::new(TogglePalette), cx);
            a.navigate(Route::Edit("example/kaishi:oxygen".into()), w, cx)
        })?;
        shoot(&mut cx, "edit-cloze", &|a, w, cx| {
            a.navigate(Route::Edit("example/kaishi:wa-topic".into()), w, cx)
        })?;
        let pkg2 = pkg.clone();
        shoot(&mut cx, "import-preview", &move |a, w, cx| {
            a.navigate(Route::Import(Some(pkg2.clone())), w, cx)
        })?;
        shoot(&mut cx, "browse", &|a, w, cx| {
            a.navigate(Route::Browse(None), w, cx)
        })?;
        shoot(&mut cx, "browse-actions", &|a, w, cx| {
            if let Some(b) = a.page::<crate::screens::browse::BrowseView>() {
                b.update(cx, |b, cx| b.mark_two(w, cx));
            }
        })?;
        shoot(&mut cx, "stats", &|a, w, cx| {
            a.navigate(Route::Stats(None), w, cx)
        })?;
        shoot(&mut cx, "deck-options", &|a, w, cx| {
            a.navigate(Route::Deck("example/kaishi".into()), w, cx)
        })?;
        shoot(&mut cx, "conflicts", &|a, w, cx| {
            a.navigate(Route::Conflicts, w, cx)
        })?;
        shoot(&mut cx, "settings", &|a, w, cx| {
            a.navigate(Route::Settings, w, cx)
        })?;
        // A package with no note file: the validator's message and fix.
        let empty = tmp.join("no-notes");
        std::fs::create_dir_all(&empty)?;
        std::fs::write(
            empty.join("deck.yaml"),
            "format: open-deck\nid: example/empty\ntitle: Empty\n",
        )?;
        shoot(&mut cx, "import-no-note-file", &move |a, w, cx| {
            a.navigate(Route::Import(Some(empty.clone())), w, cx)
        })?;
        // A typed cloze: it answers the cards before it, and undo takes
        // those answers back for the next scheme.
        // Answers run off the main thread: each waits for the executor.
        let mut skipped = 0;
        let on_app = |cx: &mut HeadlessAppContext, f: Step| -> Result<()> {
            cx.update_window(handle, |_, window, cx| {
                app.update(cx, |a, cx| f(a, window, cx))
            })?;
            settle(cx, handle)
        };
        on_app(&mut cx, &|a, w, cx| {
            a.navigate(Route::Study(Some("example/kaishi".into())), w, cx)
        })?;
        while skipped < 50 {
            let done = cx.update(|cx| {
                app.read(cx)
                    .study()
                    .is_none_or(|s| s.read(cx).shows_note("rust-move"))
            });
            if done {
                break;
            }
            on_app(&mut cx, &study(|s, w, cx| s.reveal(w, cx)))?;
            on_app(&mut cx, &study(|s, w, cx| s.answer(Grade::Good, w, cx)))?;
            skipped += 1;
        }
        shoot(
            &mut cx,
            "study-typed-cloze",
            &study(|s, w, cx| s.type_answer("moved", w, cx)),
        )?;
        shoot(
            &mut cx,
            "study-typed-cloze-back",
            &study(|s, w, cx| s.reveal(w, cx)),
        )?;
        cx.update_window(handle, |_, window, cx| {
            app.update(cx, |a, cx| {
                if let Some(s) = a.study().cloned() {
                    s.update(cx, |s, cx| {
                        for _ in 0..skipped {
                            s.undo(window, cx);
                        }
                    });
                }
            })
        })?;
        close(&mut cx, handle);
    }

    // The window instead of the account when it cannot open.
    for dark in [false, true] {
        cx.update(|cx| AppTheme::set(dark, cx));
        let message = format!(
            "{} is damaged. Quit Inza, move it away together with the -wal and -shm files beside it, and open Inza again: signing in brings back what this computer synced. Changes that were not synced stay in the moved file.",
            tmp.join("account/inza.sqlite").display()
        );
        let handle = open(&mut cx, 760.0, 420.0, move |_, cx| {
            cx.new(|_| crate::screens::startup::StartupError {
                message,
                dir: Some(std::path::PathBuf::from("/tmp")),
            })
        })?;
        settle(&mut cx, handle)?;
        let scheme = if dark { "dark" } else { "light" };
        cx.capture_screenshot(handle)?
            .save(out.join(format!("startup-error__{scheme}.png")))?;
        count += 1;
        close(&mut cx, handle);
    }

    // Stress: odd text and a huge card, in the smallest window, the
    // default one, and a very large one.
    let stress = stress_decks(&tmp.join("stress"))?;
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            for path in &stress {
                let prepared = inza_core::import::prepare_path(path).map_err(|e| e.to_string())?;
                s.store()
                    .apply_import(&prepared, &Default::default())
                    .map_err(|e| e.to_string())?;
            }
            s.reload(cx);
            Ok::<_, String>(())
        })
    })
    .map_err(anyhow::Error::msg)?;
    for dark in [false, true] {
        let scheme = if dark { "dark" } else { "light" };
        let theme = if dark {
            ThemeChoice::Dark
        } else {
            ThemeChoice::Light
        };
        cx.update(|cx| {
            state.update(cx, |s, cx| s.set_theme(theme, cx)).ok();
            AppTheme::set(dark, cx);
        });
        for (w, h) in [(720.0, 560.0), (1180.0, 880.0), (2560.0, 1600.0)] {
            for deck in ["stress/text", "stress/huge"] {
                let slot: Rc<std::cell::RefCell<Option<Entity<InzaApp>>>> = Default::default();
                let (state2, slot2) = (state.clone(), slot.clone());
                let handle = open(&mut cx, w, h, move |window, cx| {
                    let e = cx.new(|cx| InzaApp::new(state2, window, cx));
                    *slot2.borrow_mut() = Some(e.clone());
                    e
                })?;
                let app = slot.borrow().clone().context("no app view")?;
                cx.update_window(handle, |_, window, cx| {
                    app.update(cx, |a, cx| {
                        a.navigate(Route::Study(Some(deck.into())), window, cx);
                        if let Some(s) = a.study().cloned() {
                            s.update(cx, |s, cx| s.reveal(window, cx));
                        }
                    })
                })?;
                settle(&mut cx, handle)?;
                let image = cx.capture_screenshot(handle)?;
                let name = deck.replace('/', "-");
                image.save(out.join(format!("{name}-{w}x{h}__{scheme}.png")))?;
                count += 1;
                close(&mut cx, handle);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    println!(
        "inza-desktop: wrote {count} app screenshots to {}",
        out.display()
    );
    Ok(())
}

/// Two one-note decks for the stress shots: odd Unicode and right-to-left
/// text, and a huge answer (long text, deep nesting, a big matrix).
fn stress_decks(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let text = r#"  - id: odd
    type: prompt_response
    prompt: "Z̷̢̛͓a̸͈͠l̶̰̓g̵̱̈o̴̬͝ 👨‍👩‍👧‍👦 🇯🇵🇺🇦 क्षत्रिय ภาษาไทย 한국어"
    answer: >-
      <p>العربية 123 مع English في الوسط</p>
      <p>עברית (בסוגריים) 2026 ועוד</p>
      <p>DonaudampfschifffahrtselektrotechnikerunterbeamtengesellschaftDonaudampfschifffahrtselektrotechnikerunterbeamtengesellschaft</p>
      <p>&#x202E;override&#x202C; می‌خواهم e&#x301; ﬃ ℵ₀ 𝔘𝔫𝔦𝔠𝔬𝔡𝔢 &#xFEFF;&#x200B;</p>
"#;
    let paras: String = (0..400)
        .map(|i| format!("<p>Paragraph {i} with <b>bold</b> and <i>italic</i> words.</p>"))
        .collect();
    let quotes = format!(
        "{}deep{}",
        "<blockquote>".repeat(60),
        "</blockquote>".repeat(60)
    );
    let rows: String = (0..20)
        .map(|r| {
            let cells: String = (0..20)
                .map(|c| format!("<mtd><mn>{}</mn></mtd>", r * 20 + c))
                .collect();
            format!("<mtr>{cells}</mtr>")
        })
        .collect();
    let huge = format!(
        "  - id: huge\n    type: prompt_response\n    prompt: A huge answer\n    answer: '{quotes}<math display=\"block\"><mtable>{rows}</mtable></math>{paras}'\n"
    );
    let mut out = Vec::new();
    for (id, title, notes) in [
        ("stress/text", "Odd text", text.to_string()),
        ("stress/huge", "Huge card", huge),
    ] {
        let root = dir.join(id.replace('/', "-"));
        std::fs::create_dir_all(root.join("notes"))?;
        std::fs::write(
            root.join("deck.yaml"),
            format!("format: open-deck\nid: {id}\ntitle: {title}\n"),
        )?;
        std::fs::write(root.join("notes/a.yaml"), format!("notes:\n{notes}"))?;
        out.push(root);
    }
    Ok(out)
}

/// A 480×320 lossless WebP: sky, sun, and hills.
fn demo_picture() -> Result<Vec<u8>> {
    let (w, h) = (480u32, 320u32);
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32, y as f32);
        let hill1 = 230.0 + 30.0 * (fx / 70.0).sin();
        let hill2 = 260.0 + 22.0 * (fx / 45.0 + 1.3).cos();
        let sun = ((fx - 360.0).powi(2) + (fy - 80.0).powi(2)).sqrt();
        let px = if fy > hill2 {
            [62, 122, 74]
        } else if fy > hill1 {
            [96, 158, 98]
        } else if sun < 34.0 {
            [255, 196, 84]
        } else {
            let t = fy / 230.0;
            [
                (120.0 + 90.0 * t) as u8,
                (170.0 + 60.0 * t) as u8,
                (230.0 - 10.0 * t) as u8,
            ]
        };
        image::Rgba([px[0], px[1], px[2], 255])
    });
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out).encode(
        img.as_raw(),
        w,
        h,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}
