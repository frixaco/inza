//! Design tokens from `design-system/tokens.css` and the bundled fonts.
//!
//! Every `light-dark()` pair in tokens.css is one field here; [`Palette::get`]
//! picks the scheme. Content colors (the seven names) come from
//! `inza_render::color_shades`, so all painters share one table.

use std::borrow::Cow;

use gpui_kit::{App, Global, Hsla, Rgba, rgb, rgba};
use inza_render::{ColorName, ColorScheme, HighlightKind, Rgb};

/// `--font-ui`.
pub const FONT_UI: &str = "Space Grotesk";
/// `--font-mono`.
pub const FONT_MONO: &str = "Space Mono";
/// `--font-card`.
pub const FONT_CARD: &str = "Zen Kaku Gothic New";

/// The bundled fonts (SIL Open Font License 1.1, see `assets/fonts/OFL-*.txt`)
/// and the math font of inza-math.
pub fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/SpaceGrotesk-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/SpaceGrotesk-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/SpaceGrotesk-SemiBold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/SpaceGrotesk-Bold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/SpaceMono-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/SpaceMono-Bold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/SpaceMono-Italic.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/SpaceMono-BoldItalic.ttf")),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/ZenKakuGothicNew-Regular.ttf"
        )),
        Cow::Borrowed(include_bytes!(
            "../assets/fonts/ZenKakuGothicNew-Medium.ttf"
        )),
        Cow::Borrowed(include_bytes!("../assets/fonts/ZenKakuGothicNew-Bold.ttf")),
        Cow::Borrowed(inza_math::font_data()),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("inza-desktop: could not load the bundled fonts: {err}");
    }
}

/// The resolved tokens of one scheme (the ones the desktop app draws with).
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: Hsla,
    pub surface: Hsla,
    pub sunk: Hsla,
    pub hover: Hsla,
    pub line: Hsla,
    pub line_strong: Hsla,
    pub ink: Hsla,
    pub ink2: Hsla,
    pub ink3: Hsla,
    pub shadow: Hsla,
    pub orange: Hsla,
    pub orange_ink: Hsla,
    pub focus: Hsla,
    pub again: Hsla,
    pub hard: Hsla,
    pub good: Hsla,
    pub easy: Hsla,
    pub again_press: Hsla,
    pub hard_press: Hsla,
    pub good_press: Hsla,
    pub easy_press: Hsla,
    pub on_again: Hsla,
    pub on_hard: Hsla,
    pub on_good: Hsla,
    pub on_easy: Hsla,
    pub again_ink: Hsla,
    pub hard_ink: Hsla,
    pub good_ink: Hsla,
    pub easy_ink: Hsla,
    pub heat1: Hsla,
    pub heat2: Hsla,
    pub heat3: Hsla,
    pub scrim: Hsla,
}

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

fn hexa(value: u32) -> Hsla {
    rgba(value).into()
}

impl Palette {
    pub fn get(dark: bool) -> Palette {
        // `light-dark(a, b)`.
        let ld = |light: u32, dark_value: u32| hex(if dark { dark_value } else { light });
        Palette {
            dark,
            bg: ld(0xefeeea, 0x171716),
            surface: ld(0xfbfaf8, 0x222120),
            sunk: ld(0xe7e5e0, 0x121211),
            hover: ld(0xe9e7e2, 0x2c2b29),
            line: ld(0xdedbd5, 0x2f2e2c),
            line_strong: ld(0xcdc9c1, 0x45443f),
            ink: ld(0x1c1b19, 0xeeebe4),
            ink2: ld(0x45433e, 0xc2beb6),
            ink3: ld(0x5f5c56, 0x9a968e),
            shadow: if dark {
                hexa(0x00000066)
            } else {
                hexa(0x1c1b1914)
            },
            orange: hex(0xff5a00),
            orange_ink: ld(0x953200, 0xff7a33),
            focus: ld(0xd14800, 0xff7a33),
            again: ld(0xc1272d, 0xc62f33),
            hard: ld(0xf2b630, 0xe9ad27),
            good: ld(0x2c7a45, 0x2f7f49),
            easy: ld(0x1d5fc4, 0x2563c9),
            again_press: ld(0xa01f24, 0xa82529),
            hard_press: ld(0xdba224, 0xcf9719),
            good_press: ld(0x21613a, 0x23663a),
            easy_press: ld(0x174fa6, 0x1d52ab),
            on_again: hex(0xffffff),
            on_hard: hex(0x1c1b19),
            on_good: hex(0xffffff),
            on_easy: hex(0xffffff),
            again_ink: ld(0xa81f24, 0xff8077),
            hard_ink: ld(0x7a4f00, 0xf2c14e),
            good_ink: ld(0x1d6535, 0x73d394),
            easy_ink: ld(0x1a55b0, 0x82b8ff),
            heat1: ld(0xcfcbc3, 0x3a3936),
            heat2: ld(0xa19d94, 0x615f59),
            heat3: ld(0x6c6861, 0x9a968e),
            scrim: if dark {
                hexa(0x000000a6)
            } else {
                hexa(0x1c1b1966)
            },
        }
    }

    pub fn scheme(&self) -> ColorScheme {
        if self.dark {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        }
    }

    /// `color: <name>` on the card surface.
    pub fn content_text(&self, name: ColorName) -> Hsla {
        to_hsla(inza_render::color_shades(name, self.scheme()).text)
    }

    /// `background-color: <name>` under ink text.
    pub fn content_background(&self, name: ColorName) -> Hsla {
        to_hsla(inza_render::color_shades(name, self.scheme()).background)
    }

    /// The fill of `mark` without `background-color`.
    pub fn mark(&self) -> Hsla {
        to_hsla(inza_render::default_mark_background(self.scheme()))
    }

    /// A code highlight kind; `None` is ordinary ink.
    pub fn highlight(&self, kind: HighlightKind) -> Option<Hsla> {
        inza_render::highlight_color(kind, self.scheme()).map(to_hsla)
    }
}

pub fn to_hsla(c: Rgb) -> Hsla {
    Rgba {
        r: c.r as f32 / 255.0,
        g: c.g as f32 / 255.0,
        b: c.b as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

/// The app's theme: light (the default) or dark.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppTheme {
    pub dark: bool,
}

impl Global for AppTheme {}

impl AppTheme {
    pub fn palette(cx: &App) -> Palette {
        Palette::get(cx.try_global::<AppTheme>().is_some_and(|t| t.dark))
    }

    /// Switches the scheme, and maps the tokens onto the GPUI Kit theme so its
    /// controls (the typed-answer input, scrollbars) match.
    pub fn set(dark: bool, cx: &mut App) {
        use gpui_kit::component::{Theme, ThemeMode};
        cx.set_global(AppTheme { dark });
        Theme::change(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            None,
            cx,
        );
        let p = Palette::get(dark);
        let theme = Theme::global_mut(cx);
        theme.font_family = FONT_UI.into();
        theme.mono_font_family = FONT_MONO.into();
        theme.radius = gpui_kit::px(10.0);
        theme.background = p.bg;
        theme.foreground = p.ink;
        theme.border = p.line_strong;
        theme.input = p.line_strong;
        theme.ring = p.focus;
        theme.caret = p.focus;
        theme.muted_foreground = p.ink3;
        theme.selection = p.focus.opacity(0.25);
        theme.popover = p.surface;
        theme.popover_foreground = p.ink;
        theme.secondary = p.surface;
        theme.secondary_foreground = p.ink;
        theme.accent = p.hover;
        theme.accent_foreground = p.ink;
        cx.refresh_windows();
    }
}
