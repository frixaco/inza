//! `--screenshot <dir>`: renders every fixture side offscreen with GPUI's
//! headless renderer (Metal on macOS, WGPU on Linux), with no window on
//! screen and no screen-recording permission.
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
            p,
            width: CARD_WIDTH - 50.0,
            hint_open: false,
            on_toggle_hint: None,
            input: None,
            comparisons: self.comparisons.clone(),
        };
        let height = self.height.clone();
        div().size_full().bg(p.bg).p(px(MARGIN)).child(
            div()
                .relative()
                .w(px(CARD_WIDTH))
                .child(card::chrome(self.title.clone(), &self.card, card::face(&self.card, &ctx), &p))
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

fn window_options(width: f32, height: f32) -> WindowOptions {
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
    anyhow::ensure!(!fixtures.is_empty(), "no fixtures in {}", fixtures::fixtures_dir().display());
    let mut cx = HeadlessAppContext::with_platform(
        gpui_headless::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_headless::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::load_fonts(cx);
    });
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
                        if variant.is_empty() { "default" } else { variant },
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
            let Some(index) = fixtures.iter().position(|f| f.name == name) else { continue };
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
    println!("inza-desktop: wrote {count} screenshots to {}", dir.display());
    Ok(())
}

fn open<V: Render + 'static>(
    cx: &mut HeadlessAppContext,
    width: f32,
    height: f32,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> Result<AnyWindowHandle> {
    let (handle, _) = cx.update(|cx| gpui_kit::open_window(window_options(width, height), cx, build))?;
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
        if variant.is_empty() { "default" } else { variant }
    );
    let shot = CardShot {
        title,
        card,
        comparisons,
        height: height.clone(),
    };
    let handle = open(cx, CARD_WIDTH + MARGIN * 2.0, STAGE_HEIGHT, move |_, cx| cx.new(|_| shot))?;
    let image = cx.capture_screenshot(handle)?;
    close(cx, handle);
    let scale = image.width() as f32 / (CARD_WIDTH + MARGIN * 2.0);
    let crop = (((height.get() + MARGIN * 2.0) * scale).ceil() as u32).min(image.height());
    let cropped = image::imageops::crop_imm(&image, 0, 0, image.width(), crop).to_image();
    cropped.save(file).with_context(|| file.display().to_string())?;
    Ok(())
}
