//! Inza desktop (GPUI Kit). For now: the native card painter and a gallery
//! of the shared card fixtures.
//!
//! ```text
//! inza-desktop [--dark] [--fixture <name>] [--revealed]
//! inza-desktop --screenshot <dir>     (build with --features screenshot)
//! ```

mod card;
mod fixtures;
mod gallery;
#[cfg(feature = "screenshot")]
mod screenshot;
mod text;
mod theme;

use std::rc::Rc;

use gpui_kit::*;

use crate::gallery::Gallery;
use crate::theme::AppTheme;

struct Args {
    dark: bool,
    fixture: Option<String>,
    revealed: bool,
    screenshot: Option<String>,
}

fn parse_args() -> Args {
    let mut args = Args {
        dark: false,
        fixture: None,
        revealed: false,
        screenshot: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dark" => args.dark = true,
            "--revealed" => args.revealed = true,
            "--fixture" => args.fixture = it.next(),
            "--screenshot" => args.screenshot = it.next(),
            "-h" | "--help" => {
                println!(
                    "inza-desktop [--dark] [--fixture <name>] [--revealed]\n\
                     inza-desktop --screenshot <dir>   renders every fixture offscreen \
                     (build with --features screenshot)"
                );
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

fn main() {
    let args = parse_args();
    if let Some(dir) = args.screenshot {
        #[cfg(feature = "screenshot")]
        {
            if let Err(err) = screenshot::run(std::path::Path::new(&dir)) {
                eprintln!("inza-desktop: screenshots failed: {err:#}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(not(feature = "screenshot"))]
        {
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
        let fixtures = Rc::new(fixtures::load());
        let selected = args
            .fixture
            .as_deref()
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
        let revealed = args.revealed;
        gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| Gallery::new(fixtures, selected, revealed, window, cx))
        })
        .expect("failed to open the gallery window");
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
