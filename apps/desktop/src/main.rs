//! Inza desktop (GPUI Kit): the study app on the shared Rust core, with
//! the native card painter.
//!
//! ```text
//! inza-desktop [--dark] [--data-dir <dir>] [--import <package>]
//! inza-desktop --gallery [--fixture <name>] [--revealed]   card fixtures
//! inza-desktop --screenshot <dir>     (build with --features screenshot)
//! ```

mod account;
mod app;
mod audio;
mod card;
mod fixtures;
mod gallery;
mod media;
mod net;
mod screens;
#[cfg(feature = "screenshot")]
mod screenshot;
mod status;
mod sync;
mod text;
mod theme;
mod ui;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::*;

use crate::account::{Account, ThemeChoice};
use crate::app::InzaApp;
use crate::gallery::Gallery;
use crate::theme::AppTheme;

struct Args {
    dark: bool,
    data_dir: Option<PathBuf>,
    import: Option<PathBuf>,
    gallery: bool,
    fixture: Option<String>,
    revealed: bool,
    screenshot: Option<String>,
    screenshot_app: Option<String>,
}

const HELP: &str = "inza-desktop [--dark] [--data-dir <dir>] [--import <package>]
    The Inza app. The account lives in the platform data directory
    (or --data-dir, or $INZA_DESKTOP_DIR). --import opens the import
    preview of a deck package (a folder or a ZIP). --dark starts dark.
inza-desktop --gallery [--fixture <name>] [--revealed]
    The card fixture gallery (debug).
inza-desktop --screenshot <dir> | --screenshot-app <dir>
    Renders the card fixtures, or the app screens on a temporary account
    with the DECK_DESIGN §13 example, offscreen
    (build with --features screenshot).";

fn parse_args() -> Args {
    let mut args = Args {
        dark: false,
        data_dir: None,
        import: None,
        gallery: false,
        fixture: None,
        revealed: false,
        screenshot: None,
        screenshot_app: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dark" => args.dark = true,
            "--revealed" => args.revealed = true,
            "--gallery" => args.gallery = true,
            "--fixture" => {
                args.gallery = true;
                args.fixture = it.next();
            }
            "--data-dir" => args.data_dir = it.next().map(PathBuf::from),
            "--import" => args.import = it.next().map(PathBuf::from),
            "--screenshot" => args.screenshot = it.next(),
            "--screenshot-app" => args.screenshot_app = it.next(),
            "-h" | "--help" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            other => {
                eprintln!("inza-desktop: unknown argument {other:?} (see --help)");
                std::process::exit(2);
            }
        }
    }
    args
}

/// Opens the card fixture gallery in its own window.
pub fn open_gallery(cx: &mut App) {
    open_gallery_at(None, false, cx);
}

fn open_gallery_at(fixture: Option<&str>, revealed: bool, cx: &mut App) {
    let fixtures = Rc::new(fixtures::load());
    let selected = fixture
        .and_then(|name| fixtures.iter().position(|f| f.name.starts_with(name)))
        .unwrap_or(0);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1440.0), px(900.0)), cx))),
        titlebar: Some(TitlebarOptions {
            title: Some("Inza · Card fixtures".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    if let Err(err) = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| Gallery::new(fixtures, selected, revealed, window, cx))
    }) {
        eprintln!("inza-desktop: cannot open the gallery: {err}");
    }
}

fn menus(cx: &mut App) {
    use crate::app::*;
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-o", ImportDeck, None),
        KeyBinding::new("cmd-1", ShowDecks, None),
        KeyBinding::new("cmd-2", ShowBrowse, None),
        KeyBinding::new("cmd-3", ShowConflicts, None),
        KeyBinding::new("cmd-shift-d", ToggleTheme, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &OpenGallery, cx| open_gallery(cx));
    cx.set_menus([
        Menu::new("Inza").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit Inza", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Import Deck…", ImportDeck),
            MenuItem::action("Sync Now", SyncNow),
        ]),
        Menu::new("View").items([
            MenuItem::action("Decks", ShowDecks),
            MenuItem::action("Browse", ShowBrowse),
            MenuItem::action("Conflicts", ShowConflicts),
            MenuItem::separator(),
            MenuItem::action("Command Palette", TogglePalette),
            MenuItem::action("Toggle Dark Theme", ToggleTheme),
            MenuItem::separator(),
            MenuItem::action("Card Fixtures", OpenGallery),
        ]),
    ]);
}

fn main() {
    let args = parse_args();
    if let Some((dir, app)) = args
        .screenshot
        .clone()
        .map(|d| (d, false))
        .or_else(|| args.screenshot_app.clone().map(|d| (d, true)))
    {
        #[cfg(feature = "screenshot")]
        {
            let dir = std::path::Path::new(&dir);
            let r = if app { screenshot::run_app(dir) } else { screenshot::run(dir) };
            if let Err(err) = r {
                eprintln!("inza-desktop: screenshots failed: {err:#}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(not(feature = "screenshot"))]
        {
            let _ = app;
            eprintln!(
                "inza-desktop: --screenshot {dir} needs the `screenshot` feature: \
                 cargo run -p inza-desktop --features screenshot -- --screenshot {dir}"
            );
            std::process::exit(2);
        }
    }

    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        theme::load_fonts(cx);
        AppTheme::set(args.dark, cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        if args.gallery {
            open_gallery_at(args.fixture.as_deref(), args.revealed, cx);
            cx.activate(true);
            return;
        }
        type Opened = (Arc<Mutex<Account>>, Arc<Mutex<inza_core::Store>>);
        let opened = (|| -> Result<Opened, String> {
            let dir = match args.data_dir.clone() {
                Some(d) => d,
                None => Account::default_dir()?,
            };
            let mut acct = Account::open(dir)?;
            if args.dark {
                acct.cfg.theme = ThemeChoice::Dark;
            }
            let store = acct.open_store()?;
            Ok((Arc::new(Mutex::new(acct)), Arc::new(Mutex::new(store))))
        })();
        let (acct, store) = match opened {
            Ok(x) => x,
            Err(e) => {
                eprintln!("inza-desktop: {e}");
                std::process::exit(1);
            }
        };
        menus(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1180.0), px(880.0)), cx))),
            // The app's top bar draws the title bar area in the page colour.
            titlebar: Some(TitlebarOptions {
                title: Some("Inza".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(20.0), px(23.0))),
            }),
            window_min_size: Some(size(px(720.0), px(560.0))),
            ..Default::default()
        };
        let import = args.import.clone();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                let mut app = InzaApp::new(store, acct, true, window, cx);
                if let Some(path) = import {
                    app.go(app::Screen::Import, window, cx);
                    app.prepare_package(path, window, cx);
                }
                app
            })
        });
        if let Err(err) = opened {
            eprintln!("inza-desktop: cannot open the window: {err}");
            std::process::exit(1);
        }
        cx.activate(true);
    });
}
