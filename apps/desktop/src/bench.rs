//! `--bench <dir> [--notes N]`: drives the app views offscreen on a
//! generated collection and prints the time of each step (build with
//! `--features screenshot`, which brings GPUI's headless renderer).
//!
//! The collection (N notes in 5 decks, default 50 000, plus a deck of
//! heavy cards) is made once in `<dir>/collection-<N>` and copied for each
//! run, so each run starts from the same state.
//!
//! GPUI's headless context runs background tasks on the main thread when
//! the bench waits for them (`run_until_parked`). So each step reports the
//! main-thread time of the action and its frame (`sync`), and the time
//! until its background work is done too (`total`).
//!
//! Each frame is `Window::draw`: layout, prepaint, and paint into a scene,
//! with GPUI's real text system. The GPU does not draw it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use gpui_kit::*;
use inza_core::render::Side;
use inza_core::sched::Grade;

use crate::account::Account;
use crate::app::{InzaApp, Route};
use crate::card::{self, Ctx};
use crate::screens::browse::BrowseView;
use crate::state::AppState;
use crate::theme::{self, AppTheme};

const DECKS: usize = 5;
const HEAVY_DECK: &str = "bench/heavy";

/// Heavy notes: (id, what it stresses).
const HEAVY: [&str; 6] = ["deep", "math", "table", "matrix", "long", "image"];

struct Report {
    rows: Vec<(String, String)>,
}

impl Report {
    fn line(&mut self, name: &str, value: String) {
        println!("{name:<34} {value}");
        self.rows.push((name.to_string(), value));
    }

    fn ms(&mut self, name: &str, d: Duration) {
        self.line(name, format!("{:>9.1} ms", ms(d)));
    }

    /// Median, p95, and max of repeated samples.
    fn spread(&mut self, name: &str, mut v: Vec<Duration>) {
        v.sort();
        let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
        self.line(
            name,
            format!(
                "{:>9.1} ms median  {:>8.1} p95  {:>8.1} max  (n={})",
                ms(at(0.5)),
                ms(at(0.95)),
                ms(at(1.0)),
                v.len()
            ),
        );
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The resident memory of this process, in MB (`ps`).
fn rss_mb() -> f64 {
    std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0)
}

pub fn run(dir: &Path, notes: usize) -> Result<()> {
    let mut r = Report { rows: Vec::new() };
    println!("inza-desktop bench: {notes} notes, load {}", load_average());
    let pristine = collection(dir, notes)?;
    let run_dir = dir.join(format!("run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&run_dir);
    copy_dir(&pristine, &run_dir)?;
    let result = bench(&run_dir, &mut r);
    let _ = std::fs::remove_dir_all(&run_dir);
    result?;
    r.line("load average after", load_average());
    Ok(())
}

fn load_average() -> String {
    std::process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map_or_else(String::new, |s| s.trim().to_string())
}

fn draw(cx: &mut HeadlessAppContext, handle: AnyWindowHandle) -> Result<Duration> {
    let t = Instant::now();
    cx.update_window(handle, |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    })?;
    Ok(t.elapsed())
}

/// Runs `f` on the app, then draws: (main-thread time, time until the
/// background work it started is done and drawn).
fn step(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    app: &Entity<InzaApp>,
    f: impl FnOnce(&mut InzaApp, &mut Window, &mut Context<InzaApp>),
) -> Result<(Duration, Duration)> {
    let t = Instant::now();
    cx.update_window(handle, |_, window, cx| {
        app.update(cx, |a, cx| f(a, window, cx))
    })?;
    draw(cx, handle)?;
    let sync = t.elapsed();
    cx.run_until_parked();
    draw(cx, handle)?;
    Ok((sync, t.elapsed()))
}

fn bench(run_dir: &Path, r: &mut Report) -> Result<()> {
    r.line("rss at start", format!("{:>9.1} MB", rss_mb()));
    let mut cx = HeadlessAppContext::with_platform(
        gpui_headless::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_headless::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::load_fonts(cx);
        AppTheme::set(false, cx);
    });

    // ---- launch ----
    let t0 = Instant::now();
    let acct = Account::open(run_dir.join("account")).map_err(anyhow::Error::msg)?;
    let store = acct.open_store().map_err(anyhow::Error::msg)?;
    let opened = t0.elapsed();
    let t = Instant::now();
    let state = cx.update(|cx| cx.new(|cx| AppState::new(store, acct, false, cx)));
    let state_new = t.elapsed();
    let t = Instant::now();
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<InzaApp>>>> = Default::default();
    let (state2, slot2) = (state.clone(), slot.clone());
    let (handle, _) = cx.update(|cx| {
        gpui_kit::open_window(window_options(1180.0, 880.0), cx, move |window, cx| {
            let e = cx.new(|cx| InzaApp::new(state2, window, cx));
            *slot2.borrow_mut() = Some(e.clone());
            e
        })
    })?;
    draw(&mut cx, handle)?;
    let first_frame = t.elapsed();
    let first_sync = t0.elapsed();
    cx.run_until_parked();
    draw(&mut cx, handle)?;
    let app = slot.borrow().clone().context("no app view")?;
    let decks = state.read_with(&cx, |s, _| s.overview.decks.len());
    r.ms("launch: open store", opened);
    r.ms("launch: app state (overview)", state_new);
    r.ms("launch: window + first frame", first_frame);
    r.ms("launch: to deck list (sync)", first_sync);
    r.ms("launch: to deck list (total)", t0.elapsed());
    r.line("launch: decks shown", decks.to_string());
    r.line("rss after launch", format!("{:>9.1} MB", rss_mb()));

    // ---- deck list frames ----
    let frames = (0..30)
        .map(|_| draw(&mut cx, handle))
        .collect::<Result<Vec<_>>>()?;
    r.spread("frame: deck list", frames);

    // ---- study ----
    let (sync, total) = step(&mut cx, handle, &app, |a, w, cx| {
        a.navigate(Route::Study(None), w, cx)
    })?;
    r.ms("study: first card (sync)", sync);
    r.ms("study: first card (total)", total);
    let study = app
        .read_with(&cx, |a, _| a.study().cloned())
        .context("no study view")?;
    let (mut reveal, mut reveal_total, mut answer, mut answer_total) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..8 {
        let s = study.clone();
        let (a, b) = step(&mut cx, handle, &app, move |_, w, cx| {
            s.update(cx, |s, cx| s.reveal(w, cx))
        })?;
        reveal.push(a);
        reveal_total.push(b);
        let s = study.clone();
        let (a, b) = step(&mut cx, handle, &app, move |_, w, cx| {
            s.update(cx, |s, cx| s.answer(Grade::Good, w, cx))
        })?;
        answer.push(a);
        answer_total.push(b);
    }
    // The deck numbers are read when the answers pause.
    let t = Instant::now();
    cx.advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    draw(&mut cx, handle)?;
    r.ms("study: overview read after answers", t.elapsed());
    r.spread("study: reveal (sync)", reveal);
    r.spread("study: reveal (total)", reveal_total);
    r.spread("study: answer to next (sync)", answer);
    r.spread("study: answer to next (total)", answer_total);
    let frames = (0..60)
        .map(|_| draw(&mut cx, handle))
        .collect::<Result<Vec<_>>>()?;
    r.spread("frame: study card", frames);
    r.line("rss after study", format!("{:>9.1} MB", rss_mb()));

    // ---- browse ----
    let (sync, total) = step(&mut cx, handle, &app, |a, w, cx| {
        a.navigate(Route::Browse(None), w, cx)
    })?;
    r.ms("browse: open (sync)", sync);
    r.ms("browse: open (total)", total);
    let browse = app
        .read_with(&cx, |a, _| a.page::<BrowseView>())
        .context("not on browse")?;
    r.line(
        "browse: rows",
        browse.read_with(&cx, |b, _| b.shown_count()).to_string(),
    );
    let frames = (0..30)
        .map(|_| draw(&mut cx, handle))
        .collect::<Result<Vec<_>>>()?;
    r.spread("frame: browse (still)", frames);
    let mut scroll = Vec::new();
    for i in 0..60 {
        let b = browse.clone();
        cx.update(|cx| b.update(cx, |b, cx| b.scroll_to(i * 250, cx)));
        scroll.push(draw(&mut cx, handle)?);
    }
    r.spread("frame: browse scroll", scroll);
    let b = browse.clone();
    let (sync, total) = step(&mut cx, handle, &app, move |_, _, cx| {
        b.update(cx, |b, cx| b.scroll_to(50_000, cx))
    })?;
    r.ms("browse: jump to row 50 000 (sync)", sync);
    r.ms("browse: jump to row 50 000 (total)", total);
    r.line(
        "browse: rows in memory",
        browse.read_with(&cx, |b, _| b.loaded_rows()).to_string(),
    );
    let mut arrow = Vec::new();
    for _ in 0..30 {
        let b = browse.clone();
        let (a, _) = step(&mut cx, handle, &app, move |_, w, cx| {
            b.update(cx, |b, cx| b.select_next(w, cx))
        })?;
        arrow.push(a);
    }
    r.spread("browse: ↓ to next row + preview", arrow);
    // Typing: one keystroke per frame, as fast as a person types; the
    // background search is awaited only after the last key.
    let input = browse.read_with(&cx, |b, _| b.search_input());
    let word = "paragraph 7";
    let mut keys = Vec::new();
    let t = Instant::now();
    for n in 1..=word.len() {
        let text = word[..n].to_string();
        let input = input.clone();
        let k = Instant::now();
        cx.update_window(handle, |_, window, cx| {
            input.update(cx, |i, cx| i.replace_all(text, window, cx))
        })?;
        draw(&mut cx, handle)?;
        keys.push(k.elapsed());
        // 80 ms between keys: what a debounce sees of a fast typist.
        cx.advance_clock(Duration::from_millis(80));
    }
    cx.advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    draw(&mut cx, handle)?;
    let typed_total = t.elapsed();
    r.spread("browse: keystroke (sync)", keys);
    r.ms("browse: type 11 keys to results", typed_total);
    r.line(
        "browse: rows for \"paragraph 7\"",
        browse.read_with(&cx, |b, _| b.shown_count()).to_string(),
    );
    r.line("rss after browse", format!("{:>9.1} MB", rss_mb()));

    // ---- stats ----
    let (sync, total) = step(&mut cx, handle, &app, |a, w, cx| {
        a.navigate(Route::Stats(None), w, cx)
    })?;
    r.ms("stats: open (sync)", sync);
    r.ms("stats: open (total)", total);
    cx.update_window(handle, |_, window, _| window.remove_window())?;

    // ---- heavy cards ----
    let mut photo = None;
    for id in HEAVY {
        let card_id = format!("{HEAVY_DECK}:{id}:");
        let t = Instant::now();
        let shown = state.read_with(&cx, |s, _| s.store().show_card(&card_id, Side::Back))?;
        let show = t.elapsed();
        // An image not decoded yet decodes off the main thread.
        let t = Instant::now();
        let mut images = cx.update(|cx| state.update(cx, |s, cx| s.card_images(&shown, cx)));
        let images_sync = t.elapsed();
        cx.run_until_parked();
        let images_total = t.elapsed();
        if images.is_empty() {
            images = cx.update(|cx| state.update(cx, |s, cx| s.card_images(&shown, cx)));
        }
        let decoded = !images.is_empty();
        let shot = HeavyShot {
            card: shown.card.clone(),
            images,
        };
        let t = Instant::now();
        let (h, _) = cx.update(|cx| {
            gpui_kit::open_window(window_options(760.0, 900.0), cx, move |_, cx| {
                cx.new(|_| shot)
            })
        })?;
        draw(&mut cx, h)?;
        let open = t.elapsed();
        let frames = (0..20)
            .map(|_| draw(&mut cx, h))
            .collect::<Result<Vec<_>>>()?;
        r.ms(&format!("heavy {id}: core show_card"), show);
        if decoded {
            r.ms(&format!("heavy {id}: images (sync)"), images_sync);
            r.ms(&format!("heavy {id}: images decoded (total)"), images_total);
            photo = Some(shown);
        }
        r.ms(&format!("heavy {id}: open + first frame"), open);
        r.spread(&format!("heavy {id}: redraw"), frames);
        cx.update_window(h, |_, window, _| window.remove_window())?;
    }

    // ---- images ----
    let bytes = big_png(2400, 1601)?;
    let t = Instant::now();
    let img = crate::media::decode(&bytes).context("decode")?;
    r.ms("image: decode 2400×1601 PNG", t.elapsed());
    drop(img);
    let photo = photo.context("the heavy image did not decode")?;
    let t = Instant::now();
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            for _ in 0..1000 {
                s.card_images(&photo, cx);
            }
        })
    });
    r.ms("image: 1000 cache hits", t.elapsed());
    r.line("rss at end", format!("{:>9.1} MB", rss_mb()));
    Ok(())
}

struct HeavyShot {
    card: inza_core::render::Card,
    images: std::collections::HashMap<String, Arc<RenderImage>>,
}

impl Render for HeavyShot {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = AppTheme::palette(cx);
        let ctx = Ctx {
            images: self.images.clone(),
            ..Ctx::plain(p, 640.0)
        };
        div()
            .id("heavy")
            .size_full()
            .overflow_y_scroll()
            .bg(p.bg)
            .p(px(16.0))
            .child(card::chrome(
                "Heavy".to_string(),
                &self.card,
                card::face(&self.card, &ctx),
                &p,
            ))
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

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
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

// ---- the collection ----

/// The pristine collection of `notes` notes, made on first use.
fn collection(dir: &Path, notes: usize) -> Result<PathBuf> {
    let out = dir.join(format!("collection-{notes}"));
    if out.join("ready").exists() {
        return Ok(out);
    }
    let _ = std::fs::remove_dir_all(&out);
    let pkgs = dir.join(format!("packages-{notes}"));
    let _ = std::fs::remove_dir_all(&pkgs);
    let mut paths = Vec::new();
    for d in 0..DECKS {
        let n = notes / DECKS + usize::from(d < notes % DECKS);
        paths.push(write_pkg(
            &pkgs,
            &format!("bench/deck-{d}"),
            &format!("Bench deck {d}"),
            &plain_notes(d, n),
            &[],
        )?);
    }
    let picture = big_png(2400, 1600)?;
    paths.push(write_pkg(
        &pkgs,
        HEAVY_DECK,
        "Heavy cards",
        &heavy_notes(),
        &[("assets/images/photo.png", &picture)],
    )?);
    let acct = Account::open(out.join("account")).map_err(anyhow::Error::msg)?;
    let mut store = acct.open_store().map_err(anyhow::Error::msg)?;
    let t = Instant::now();
    for path in &paths {
        let prepared = inza_core::import::prepare_path(path)?;
        store.apply_import(&prepared, &Default::default())?;
    }
    println!(
        "made the collection in {:.1} s ({})",
        t.elapsed().as_secs_f64(),
        out.display()
    );
    drop(store);
    // One file: fold the WAL into the database.
    let conn = rusqlite::Connection::open(acct.store_path())?;
    conn.pragma_update(None, "wal_checkpoint", "TRUNCATE")?;
    drop(conn);
    std::fs::write(out.join("ready"), "")?;
    let _ = std::fs::remove_dir_all(&pkgs);
    Ok(out)
}

fn write_pkg(
    dir: &Path,
    id: &str,
    title: &str,
    notes: &str,
    assets: &[(&str, &[u8])],
) -> Result<PathBuf> {
    let root = dir.join(id.replace('/', "-"));
    std::fs::create_dir_all(root.join("notes"))?;
    std::fs::write(
        root.join("deck.yaml"),
        format!("format: open-deck\nid: {id}\ntitle: {title}\n"),
    )?;
    std::fs::write(root.join("notes/a.yaml"), format!("notes:\n{notes}"))?;
    for (path, bytes) in assets {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().expect("an asset dir"))?;
        std::fs::write(p, bytes)?;
    }
    Ok(root)
}

const WORDS: [&str; 16] = [
    "river",
    "mountain",
    "ownership",
    "borrow",
    "paragraph",
    "kanji",
    "lattice",
    "enzyme",
    "theorem",
    "harbor",
    "violet",
    "quantum",
    "syntax",
    "meadow",
    "glacier",
    "orbit",
];

/// Ordinary notes: one in four with a reverse card, one in four a cloze.
fn plain_notes(deck: usize, n: usize) -> String {
    let mut out = String::with_capacity(n * 160);
    for i in 0..n {
        let w = |k: usize| WORDS[(i * 7 + k * 3 + deck) % WORDS.len()];
        match i % 4 {
            0 => out.push_str(&format!(
                "  - {{id: n{i:06}, type: cloze, text: \"The {} of the {} is <span data-cloze=\\\"c1\\\">{} {i}</span> and <span data-cloze=\\\"c2\\\">{}</span>.\"}}\n",
                w(0), w(1), w(2), w(3)
            )),
            1 => out.push_str(&format!(
                "  - {{id: n{i:06}, type: prompt_response, prompt: \"What is the {} {i}?\", answer: \"The {} near the {}.\", reverse: \"The {} near the {} ({i})\", tags: [t/{}]}}\n",
                w(0), w(1), w(2), w(1), w(2), w(3)
            )),
            _ => out.push_str(&format!(
                "  - {{id: n{i:06}, type: prompt_response, prompt: \"<b>{}</b> {} {i}\", answer: \"A {} with <i>{}</i> words, {i}.\"}}\n",
                w(0), w(1), w(2), w(3)
            )),
        }
    }
    out
}

/// One note per [`HEAVY`] entry.
fn heavy_notes() -> String {
    let mut deep = String::new();
    for d in 0..8 {
        deep.push_str(&format!("<ul><li>Level {d} with <b>bold</b>, <i>italic</i>, <mark>marked</mark> and <code>code</code> text that wraps over the line"));
    }
    for _ in 0..8 {
        deep.push_str("</li></ul>");
    }
    let deep = deep.repeat(12);
    let terms: String = (1..=60)
        .map(|i| {
            format!(
                "<mfrac><mn>{i}</mn><msup><mi>x</mi><mn>{}</mn></msup></mfrac><mo>+</mo>",
                i % 5 + 2
            )
        })
        .collect();
    let math = format!(
        "<p>Inline <math><mrow>{terms}<mi>c</mi></mrow></math> and display:</p><math display=\"block\"><mrow>{terms}<msqrt><mi>y</mi></msqrt></mrow></math>"
    );
    let rows: String = (0..40)
        .map(|r| {
            let cells: String = (0..8)
                .map(|c| format!("<td>cell {r}·{c} with text</td>"))
                .collect();
            format!("<tr>{cells}</tr>")
        })
        .collect();
    let table = format!(
        "<table><thead><tr><th>A</th><th>B</th><th>C</th><th>D</th><th>E</th><th>F</th><th>G</th><th>H</th></tr></thead><tbody>{rows}</tbody></table>"
    );
    let mrows: String = (0..8)
        .map(|r| {
            let cells: String = (0..60)
                .map(|c| format!("<mtd><mn>{}</mn></mtd>", r * 60 + c))
                .collect();
            format!("<mtr>{cells}</mtr>")
        })
        .collect();
    let matrix = format!(
        "<math display=\"block\"><mrow><mo>(</mo><mtable>{mrows}</mtable><mo>)</mo></mrow></math>"
    );
    let long: String = (0..400)
        .map(|i| format!("<p>Paragraph {i} with <b>bold</b> and <i>italic</i> words, <ruby>漢字<rt>かんじ</rt></ruby> and more text.</p>"))
        .collect();
    let mut out = String::new();
    for (id, html) in [
        ("deep", deep),
        ("math", math),
        ("table", table),
        ("matrix", matrix),
        ("long", long),
    ] {
        out.push_str(&format!(
            "  - id: {id}\n    type: prompt_response\n    prompt: Heavy {id}\n    answer: '{}'\n",
            html.replace('\'', "''")
        ));
    }
    out.push_str(
        "  - id: image\n    type: prompt_response\n    prompt: Heavy image\n    answer:\n      - html: A photo\n        media:\n          - kind: image\n            src: assets/images/photo.png\n            alt: A generated photo\n",
    );
    out
}

/// A noisy picture, so PNG cannot compress it to nothing.
fn big_png(w: u32, h: u32) -> Result<Vec<u8>> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        let v = x
            .wrapping_mul(2654435761)
            .wrapping_add(y.wrapping_mul(40503));
        image::Rgba([(x / 10) as u8, (y / 7) as u8, (v >> 24) as u8, 255])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}
