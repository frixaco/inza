//! Inza desktop (GPUI Kit): the study app on the shared Rust core, with
//! the native card painter. [`HELP`] lists the command-line flags.

mod account;
mod app;
mod audio;
#[cfg(feature = "screenshot")]
mod bench;
mod card;
mod fixtures;
mod format;
mod gallery;
mod live;
mod media;
mod net;
mod palette;
mod screens;
#[cfg(feature = "screenshot")]
mod screenshot;
mod state;
mod status;
mod sync;
#[cfg(test)]
mod tests;
mod text;
mod theme;
mod ui;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};

use gpui_kit::*;

use crate::account::Account;
use crate::app::{InzaApp, Route};
use crate::gallery::Gallery;
use crate::state::AppState;
use crate::theme::AppTheme;

/// Locks a mutex shared with the sync thread. A panic on that thread does
/// not take the app down: the account stays valid, and SQLite rolled back
/// the transaction that was open.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Args {
    dark: bool,
    data_dir: Option<PathBuf>,
    import: Option<PathBuf>,
    gallery: bool,
    fixture: Option<String>,
    revealed: bool,
    screenshot: Option<String>,
    screenshot_app: Option<String>,
    bench: Option<String>,
    notes: usize,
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
    (build with --features screenshot).
inza-desktop --bench <dir> [--notes N]
    Times launch, study, browse, and heavy cards offscreen on a generated
    collection of N notes (default 50 000), kept in <dir>
    (build with --features screenshot, in release).";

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
        bench: None,
        notes: 50_000,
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
            "--bench" => args.bench = it.next(),
            "--notes" => args.notes = it.next().and_then(|n| n.parse().ok()).unwrap_or(args.notes),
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
fn open_gallery_at(fixture: Option<&str>, revealed: bool, cx: &mut App) {
    let fixtures = Rc::new(fixtures::load());
    let selected = fixture
        .and_then(|name| fixtures.iter().position(|f| f.name.starts_with(name)))
        .unwrap_or(0);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1440.0), px(900.0)),
            cx,
        ))),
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

/// Opens the account's window, or, when the account cannot open, a
/// window that says why. `services`: the sync worker, audio, and the menu
/// bar item (off in tests).
fn open_account(
    data_dir: Option<PathBuf>,
    import: Option<PathBuf>,
    dark: bool,
    services: bool,
    cx: &mut App,
) {
    let dir = data_dir.map_or_else(Account::default_dir, Ok);
    let opened = dir.clone().and_then(|dir| {
        let acct = Account::open(dir)?;
        let store = acct.open_store()?;
        Ok((acct, store))
    });
    let (acct, store) = match opened {
        Ok(x) => x,
        Err(message) => {
            eprintln!("inza-desktop: {message}");
            open_startup_error(message, dir.ok(), cx);
            return;
        }
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1180.0), px(880.0)),
            cx,
        ))),
        // The app's top bar draws the title bar area in the page colour.
        titlebar: Some(TitlebarOptions {
            title: Some("Inza".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(20.0), px(23.0))),
        }),
        window_min_size: Some(size(px(720.0), px(560.0))),
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        let state = cx.new(|cx| {
            let mut s = AppState::new(store, acct, services, cx);
            s.dark_for_run = dark;
            s
        });
        cx.new(|cx| {
            let mut app = InzaApp::new(state, window, cx);
            if let Some(path) = import {
                app.navigate(Route::Import(Some(path)), window, cx);
            }
            app
        })
    });
    if let Err(err) = opened {
        eprintln!("inza-desktop: cannot open the window: {err}");
        std::process::exit(1);
    }
}

/// The window that says why the account cannot open, instead of the app.
fn open_startup_error(message: String, dir: Option<PathBuf>, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(760.0), px(420.0)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Inza".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, move |_, cx| {
        cx.new(|_| screens::startup::StartupError { message, dir })
    });
    if let Err(err) = opened {
        eprintln!("inza-desktop: cannot open the window: {err}");
        std::process::exit(1);
    }
}

actions!(
    inza,
    [
        /// The card fixture gallery, a debug window.
        OpenGallery
    ]
);

/// Key bindings by screen context. Single keys skip text fields
/// (`!Input`) and a focused button (`!Button`: ↵ and Space press it);
/// `secondary` is ⌘ on macOS and Ctrl elsewhere.
fn bind_keys(cx: &mut App) {
    use crate::app::*;
    use crate::screens::{browse, decks, edit, import, study};
    let table: Vec<(&str, Box<dyn Action>, Option<&str>)> = vec![
        ("cmd-q", Box::new(Quit), None),
        ("secondary-,", Box::new(OpenSettings), None),
        ("secondary-o", Box::new(ImportDeck), None),
        ("secondary-1", Box::new(ShowDecks), None),
        ("secondary-2", Box::new(ShowBrowse), None),
        ("secondary-3", Box::new(ShowStats), None),
        ("secondary-4", Box::new(ShowConflicts), None),
        ("secondary-shift-d", Box::new(ToggleTheme), None),
        ("secondary-k", Box::new(TogglePalette), None),
        ("escape", Box::new(Back), Some("Inza")),
        ("tab", Box::new(FocusNext), Some("Inza")),
        ("shift-tab", Box::new(FocusPrevious), Some("Inza")),
        ("enter", Box::new(decks::StudyAll), Some("Decks && !Button")),
        ("i", Box::new(decks::OpenImport), Some("Decks && !Button")),
        (
            "space",
            Box::new(study::ShowAnswer),
            Some("Study && !Input && !Button"),
        ),
        (
            "enter",
            Box::new(study::ShowAnswer),
            Some("Study && !Input && !Button"),
        ),
        (
            "1",
            Box::new(study::Again),
            Some("Study && !Input && !Button"),
        ),
        (
            "2",
            Box::new(study::Hard),
            Some("Study && !Input && !Button"),
        ),
        (
            "3",
            Box::new(study::Good),
            Some("Study && !Input && !Button"),
        ),
        (
            "4",
            Box::new(study::Easy),
            Some("Study && !Input && !Button"),
        ),
        (
            "z",
            Box::new(study::Undo),
            Some("Study && !Input && !Button"),
        ),
        (
            "secondary-z",
            Box::new(study::Undo),
            Some("Study && !Input && !Button"),
        ),
        (
            "e",
            Box::new(study::EditNote),
            Some("Study && !Input && !Button"),
        ),
        // Inside a typed-answer field, over the field's own Tab.
        ("tab", Box::new(study::NextField), Some("Study > Input")),
        (
            "shift-tab",
            Box::new(study::PreviousField),
            Some("Study > Input"),
        ),
        (
            "r",
            Box::new(study::Replay),
            Some("Study && !Input && !Button"),
        ),
        (
            "up",
            Box::new(browse::SelectPrevious),
            Some("Browse && !Input && !Button"),
        ),
        (
            "down",
            Box::new(browse::SelectNext),
            Some("Browse && !Input && !Button"),
        ),
        (
            "left",
            Box::new(browse::PreviousTab),
            Some("Browse && !Input && !Button"),
        ),
        (
            "right",
            Box::new(browse::NextTab),
            Some("Browse && !Input && !Button"),
        ),
        (
            "enter",
            Box::new(browse::OpenNote),
            Some("Browse && !Input && !Button"),
        ),
        (
            "s",
            Box::new(browse::ToggleSuspend),
            Some("Browse && !Input && !Button"),
        ),
        (
            "space",
            Box::new(browse::ToggleMark),
            Some("Browse && !Input && !Button"),
        ),
        ("secondary-enter", Box::new(import::Apply), Some("Import")),
        // Also inside a field, where the field's own ⌘↵ would add a line.
        ("secondary-enter", Box::new(edit::Save), Some("Edit")),
        (
            "secondary-enter",
            Box::new(edit::Save),
            Some("Edit > Input"),
        ),
    ];
    let bindings: Vec<KeyBinding> = table
        .into_iter()
        .map(|(keys, action, context)| {
            let context = context.map(|c| {
                KeyBindingContextPredicate::parse(c)
                    .expect("a key context")
                    .into()
            });
            KeyBinding::load(keys, action, context, false, None, cx).expect("a keystroke")
        })
        .collect();
    cx.bind_keys(bindings);
}

fn menus(cx: &mut App) {
    use crate::app::*;
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &OpenGallery, cx| open_gallery_at(None, false, cx));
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
            MenuItem::action("Stats", ShowStats),
            MenuItem::action("Sync Issues", ShowConflicts),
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
    if let Some(dir) = &args.bench {
        #[cfg(feature = "screenshot")]
        {
            if let Err(err) = bench::run(std::path::Path::new(dir), args.notes) {
                eprintln!("inza-desktop: bench failed: {err:#}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(not(feature = "screenshot"))]
        {
            eprintln!("inza-desktop: --bench {dir} needs the `screenshot` feature");
            std::process::exit(2);
        }
    }
    if let Some((dir, app)) = args
        .screenshot
        .clone()
        .map(|d| (d, false))
        .or_else(|| args.screenshot_app.clone().map(|d| (d, true)))
    {
        #[cfg(feature = "screenshot")]
        {
            let dir = std::path::Path::new(&dir);
            let r = if app {
                screenshot::run_app(dir)
            } else {
                screenshot::run(dir)
            };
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
        bind_keys(cx);
        menus(cx);
        open_account(
            args.data_dir.clone(),
            args.import.clone(),
            args.dark,
            true,
            cx,
        );
        cx.activate(true);
    });
}
