//! Design system components (`design-system/components.css`) as GPUI
//! elements, plus the few app pieces the web app adds from the same tokens
//! (text field frame, segmented choice, list, notice, version picker).

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::card::shadow;
use crate::theme::{FONT_MONO, FONT_UI, Palette};

/// A click handler for a component.
pub type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Called with the grade a grade button stands for.
pub type OnGrade = std::rc::Rc<dyn Fn(inza_core::sched::Grade, &mut Window, &mut App) + 'static>;

/// Called with `true` to open a popup, `false` to close it.
pub type OnOpen = std::rc::Rc<dyn Fn(&bool, &mut Window, &mut App) + 'static>;

pub fn text(
    s: impl Into<SharedString>,
    size: f32,
    line: f32,
    weight: FontWeight,
    color: Hsla,
) -> Div {
    div()
        .font_family(FONT_UI)
        .text_size(px(size))
        .line_height(px(line))
        .font_weight(weight)
        .text_color(color)
        .child(s.into())
}

/// `.legend`.
pub fn legend(s: impl Into<SharedString>, p: &Palette) -> Div {
    text(s, 13.0, 18.0, FontWeight::MEDIUM, p.ink3)
}

/// `.legend--ink`.
pub fn legend_ink(s: impl Into<SharedString>, p: &Palette) -> Div {
    text(s, 13.0, 18.0, FontWeight::SEMIBOLD, p.ink)
}

/// `.t-title`.
pub fn title(s: impl Into<SharedString>, p: &Palette) -> Div {
    text(s, 28.0, 34.0, FontWeight::MEDIUM, p.ink)
}

/// `.t-heading`.
pub fn heading(s: impl Into<SharedString>, p: &Palette) -> Div {
    text(s, 20.0, 26.0, FontWeight::SEMIBOLD, p.ink)
}

/// `.t-body`.
pub fn body(s: impl Into<SharedString>, p: &Palette) -> Div {
    text(s, 16.0, 24.0, FontWeight::NORMAL, p.ink2)
}

/// `.t-small`.
pub fn small(s: impl Into<SharedString>, p: &Palette) -> Div {
    text(s, 14.0, 20.0, FontWeight::NORMAL, p.ink3)
}

/// `.t-meta`.
pub fn meta(s: impl Into<SharedString>, p: &Palette) -> Div {
    text(s, 13.0, 18.0, FontWeight::NORMAL, p.ink3)
}

/// `.mono`.
pub fn mono(s: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .font_family(FONT_MONO)
        .text_size(px(13.0))
        .line_height(px(18.0))
        .text_color(color)
        .child(s.into())
}

/// `.error-text`.
pub fn error_text(s: impl Into<SharedString>, p: &Palette) -> Div {
    text(s, 14.0, 20.0, FontWeight::NORMAL, p.again_ink)
}

/// `.kbd`; `on_solid` for a kbd inside a solid button.
pub fn kbd(s: impl Into<SharedString>, p: &Palette, on_solid: bool) -> Div {
    let s: SharedString = s.into();
    div()
        .h(px(22.0))
        .min_w(px(if s.chars().count() > 2 { 48.0 } else { 22.0 }))
        .px(px(6.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(if on_solid {
            p.bg.opacity(0.45)
        } else {
            p.line_strong
        })
        .bg(if on_solid {
            transparent_black()
        } else {
            p.surface
        })
        .font_family(FONT_MONO)
        .text_size(px(12.0))
        .text_color(if on_solid { p.bg.opacity(0.8) } else { p.ink3 })
        .child(s)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    Default,
    Solid,
    Ghost,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Sm,
    Md,
    Lg,
    Xl,
}

impl Size {
    /// Height, horizontal padding, and font size.
    fn metrics(self) -> (f32, f32, f32) {
        match self {
            Size::Sm => (36.0, 12.0, 14.0),
            Size::Md => (44.0, 16.0, 15.0),
            Size::Lg => (52.0, 20.0, 16.0),
            Size::Xl => (60.0, 24.0, 17.0),
        }
    }
}

fn button_frame(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    size: Size,
) -> Stateful<Div> {
    let (h, pad, font) = size.metrics();
    let id = id.into();
    div()
        // Tests click buttons by ID (`VisualTestContext::debug_bounds`).
        .debug_selector(|| format!("button {id}"))
        .id(id)
        .h(px(h))
        .px(px(pad))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .border_1()
        .rounded(px(10.0))
        .font_family(FONT_UI)
        .text_size(px(font))
        .line_height(px(20.0))
        .whitespace_nowrap()
        .child(label.into())
}

/// `.btn` with a kind and size.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Btn,
    size: Size,
    p: &Palette,
) -> Stateful<Div> {
    let (face, edge, legend, weight, hover) = match kind {
        Btn::Default => (p.surface, p.line_strong, p.ink, FontWeight::MEDIUM, p.hover),
        Btn::Solid => (
            p.ink,
            p.ink,
            p.bg,
            FontWeight::SEMIBOLD,
            p.ink.opacity(0.88),
        ),
        Btn::Ghost => (
            transparent_black(),
            transparent_black(),
            p.ink2,
            FontWeight::MEDIUM,
            p.hover,
        ),
    };
    let b = button_frame(id, label, size)
        .bg(face)
        .border_color(edge)
        .font_weight(weight)
        .text_color(legend)
        .cursor_pointer()
        .active(|s| s.opacity(0.9));
    if kind == Btn::Ghost {
        let ink = p.ink;
        b.hover(move |s| s.bg(hover).text_color(ink))
    } else {
        b.shadow(shadow(p)).hover(move |s| s.bg(hover))
    }
}

/// `.btn:disabled`.
pub fn button_disabled(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    size: Size,
    p: &Palette,
) -> Stateful<Div> {
    button_frame(id, label, size)
        .bg(p.sunk)
        .border_color(p.line)
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.ink3)
}

/// `.switch`: a track with a knob; ink when on.
pub fn switch(id: impl Into<ElementId>, on: bool, p: &Palette) -> Stateful<Div> {
    let knob = div()
        .absolute()
        .top(px(3.0))
        .left(px(if on { 21.0 } else { 3.0 }))
        .size(px(20.0))
        .rounded_full()
        .bg(if on { p.bg } else { white() })
        .shadow(vec![BoxShadow {
            color: hsla(0.0, 0.0, 0.0, 0.24),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
            inset: false,
        }]);
    let id = id.into();
    div()
        .debug_selector(|| format!("switch {id}"))
        .id(id)
        .relative()
        .flex_none()
        .w(px(44.0))
        .h(px(26.0))
        .rounded_full()
        .bg(if on { p.ink } else { p.heat2 })
        .cursor_pointer()
        .child(knob)
}

/// `.hint-side`: a control and its shortcut.
pub fn hint_side(control: impl IntoElement, key: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(control)
        .child(kbd(key, p, false))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    New,
    Learn,
    Review,
    Warn,
    Neutral,
    Suspended,
}

/// `.badge`, with the dot for the queue kinds.
pub fn badge(s: impl Into<SharedString>, kind: Badge, p: &Palette) -> Div {
    let (color, bg, dot) = match kind {
        Badge::New => (p.easy_ink, p.easy.opacity(0.12), true),
        Badge::Learn => (p.again_ink, p.again.opacity(0.12), true),
        Badge::Review => (p.good_ink, p.good.opacity(0.12), true),
        Badge::Warn => (p.hard_ink, p.hard.opacity(0.16), true),
        Badge::Neutral => (p.ink2, p.sunk, false),
        Badge::Suspended => (p.ink3, transparent_black(), false),
    };
    let mut b = div()
        .h(px(24.0))
        .px(px(9.0))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .rounded_full()
        .bg(bg)
        .font_family(FONT_UI)
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .whitespace_nowrap();
    if kind == Badge::Suspended {
        b = b.border_1().border_color(p.line_strong);
    }
    if dot {
        b = b.child(div().size(px(6.0)).rounded_full().bg(color));
    }
    b.child(s.into())
}

pub fn fmt_int(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// One number of `.counts__row`: its queue color, or `.c-zero`.
pub fn count(n: u32, color: Hsla, width: f32, size: f32, current: bool, p: &Palette) -> Div {
    let mut d = div()
        .w(px(width))
        .flex_none()
        .flex()
        .justify_end()
        .font_family(FONT_UI)
        .text_size(px(size))
        .font_weight(if n > 0 {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if n > 0 { color } else { p.ink3 })
        .child(fmt_int(n));
    if current && n > 0 {
        d = d.child(
            div()
                .absolute()
                .bottom_0()
                .right_0()
                .w_full()
                .h(px(2.0))
                .bg(color),
        );
        d = d.relative();
    }
    d
}

/// `.counts__row`: new, learning, review.
pub fn counts_row(c: inza_core::sched::DueCounts, width: f32, p: &Palette) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(2.0))
        .line_height(px(24.0))
        .child(count(c.new, p.easy_ink, width, 15.0, false, p))
        .child(count(c.learning, p.again_ink, width, 15.0, false, p))
        .child(count(c.review, p.good_ink, width, 15.0, false, p))
}

/// `.counts__row--head`.
pub fn counts_head(width: f32, p: &Palette) -> Div {
    let cell = |s: &'static str| legend(s, p).w(px(width)).flex().justify_end();
    div()
        .flex()
        .gap(px(2.0))
        .child(cell("New"))
        .child(cell("Lrn"))
        .child(cell("Due"))
}

/// `.meter`: a track with a fill of `frac`.
pub fn meter(frac: f32, height: f32, rounded: bool, fill: Hsla, p: &Palette) -> Div {
    let frac = frac.clamp(0.0, 1.0);
    let mut track = div()
        .w_full()
        .h(px(height))
        .flex_none()
        .bg(p.sunk)
        .overflow_hidden();
    let mut bar = div().h_full().w(relative(frac)).bg(fill);
    if rounded {
        track = track.rounded_full();
        bar = bar.rounded_full();
    }
    track.child(bar)
}

/// `.seg`: a segmented choice. Each option: label, pressed, handler.
pub fn seg(
    id: impl Into<SharedString>,
    options: Vec<(SharedString, bool, OnClick)>,
    p: &Palette,
) -> Div {
    let id: SharedString = id.into();
    let mut row = div()
        .flex()
        .flex_none()
        .p(px(2.0))
        .gap(px(2.0))
        .bg(p.sunk)
        .rounded(px(10.0));
    for (i, (label, on, handler)) in options.into_iter().enumerate() {
        let ink = p.ink;
        let mut b = div()
            .debug_selector(|| format!("seg {id}-{i}"))
            .id(ElementId::Name(format!("{id}-{i}").into()))
            .h(px(32.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .rounded(px(8.0))
            .font_family(FONT_UI)
            .text_size(px(14.0))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .cursor_pointer()
            .child(label)
            .on_click(handler);
        b = if on {
            b.bg(p.surface).text_color(p.ink).shadow(shadow(p))
        } else {
            b.text_color(p.ink3).hover(move |s| s.text_color(ink))
        };
        row = row.child(b);
    }
    row
}

/// `.section`: a ruled section with a head (`legend--ink` and a meta).
pub fn section(title: impl Into<SharedString>, meta_el: Option<AnyElement>, p: &Palette) -> Div {
    let mut head = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(legend_ink(title, p));
    if let Some(m) = meta_el {
        head = head.child(m);
    }
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .pt(px(16.0))
        .border_t_1()
        .border_color(p.line)
        .child(head)
}

/// `.list`: a bordered surface of rows.
pub fn list(p: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(p.line)
        .rounded(px(10.0))
        .bg(p.surface)
        .overflow_hidden()
}

/// `.list__item`; `first` has no top rule.
pub fn list_item(first: bool, p: &Palette) -> Div {
    let mut d = div()
        .flex()
        .items_center()
        .gap(px(12.0))
        .min_h(px(52.0))
        .px(px(16.0))
        .py(px(8.0));
    if !first {
        d = d.border_t_1().border_color(p.line);
    }
    d
}

/// `.notice`: `warn` or error tone, or plain.
pub fn notice(tone: Option<Hsla>, p: &Palette) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(12.0))
        .border_1()
        .border_color(tone.map_or(p.line, |t| t.opacity(0.5)))
        .rounded(px(10.0))
        .bg(p.surface)
}

/// `.stat`: a legend over a value. `tone` colours the value; `None` is
/// `.c-zero`.
pub fn stat(
    label: &'static str,
    value: impl Into<SharedString>,
    tone: Option<Hsla>,
    p: &Palette,
) -> Div {
    let (weight, color) = match tone {
        Some(c) => (FontWeight::SEMIBOLD, c),
        None => (FontWeight::NORMAL, p.ink3),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .flex_1()
        .min_w(px(0.0))
        .child(legend(label, p))
        .child(text(value, 22.0, 28.0, weight, color).whitespace_nowrap())
}

/// A count `.stat`: in `color`, or `.c-zero` at zero.
pub fn stat_count(label: &'static str, n: u32, color: Hsla, p: &Palette) -> Div {
    stat(label, fmt_int(n), (n > 0).then_some(color), p)
}

/// `.stats`: four stats in a row.
pub fn stats<const N: usize>(items: [Div; N]) -> Div {
    div().flex().gap(px(16.0)).children(items)
}

/// `.version`: one side of a side-by-side choice.
pub fn version(
    id: impl Into<ElementId>,
    caption: &'static str,
    value: String,
    chosen: bool,
    on_click: OnClick,
    p: &Palette,
) -> Stateful<Div> {
    let edge = p.line_strong;
    let mut d = div()
        .id(id)
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .child(legend(caption, p))
        .child(text(
            if value.trim().is_empty() {
                "—".to_string()
            } else {
                value
            },
            15.0,
            22.0,
            FontWeight::NORMAL,
            p.ink,
        ))
        .on_click(on_click);
    // `.version[aria-pressed]`: an ink border doubled by an inset ring, so
    // the content does not move.
    d = if chosen {
        d.bg(p.surface)
            .border_1()
            .border_color(p.ink)
            .shadow(vec![BoxShadow {
                color: p.ink,
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(0.0),
                spread_radius: px(1.0),
                inset: true,
            }])
    } else {
        d.bg(p.bg)
            .border_1()
            .border_color(p.line)
            .hover(move |s| s.border_color(edge))
    };
    d
}

/// A duration as on the grade buttons: 45s, 10m, 3h, 5d, 3.2mo, 1.4y
/// (apps/web/src/lib/format.ts).
pub fn fmt_secs(secs: f64) -> String {
    let s = secs.max(0.0).round();
    if s < 60.0 {
        return format!("{s}s");
    }
    let m = s / 60.0;
    if m < 60.0 {
        return format!("{}m", m.round());
    }
    let h = m / 60.0;
    if h < 24.0 {
        return format!("{}h", h.round());
    }
    let d = h / 24.0;
    if d < 30.0 {
        return format!("{}d", d.round());
    }
    let trim = |x: f64| {
        if x < 10.0 {
            let t = format!("{x:.1}");
            t.strip_suffix(".0").map(str::to_string).unwrap_or(t)
        } else {
            format!("{}", x.round())
        }
    };
    let mo = d / 30.4375;
    if mo < 12.0 {
        return format!("{}mo", trim(mo));
    }
    format!("{}y", trim(d / 365.25))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// The interval a grade gives, for the button.
pub fn fmt_next(s: &inza_core::sched::Schedule) -> String {
    use inza_core::sched::Due;
    if let Due::At { ms } = s.due {
        return fmt_secs((ms - now_ms()) as f64 / 1000.0);
    }
    if s.interval_days > 0 {
        return fmt_secs(s.interval_days as f64 * 86400.0);
    }
    if s.step_secs > 0 {
        return fmt_secs(s.step_secs as f64);
    }
    "—".into()
}

pub fn fmt_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    }
}

/// Plain text of an HTML string: tags dropped, the common entities decoded.
pub fn html_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut in_rt = false;
    let mut tag = String::new();
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let t = tag.trim().to_lowercase();
                if t == "rt" || t.starts_with("rt ") {
                    in_rt = true;
                } else if t == "/rt" {
                    in_rt = false;
                } else if t == "br" || t == "br/" || t.starts_with("/p") || t.starts_with("/li") {
                    out.push('\n');
                }
            }
            _ if in_tag => tag.push(c),
            _ if in_rt => {}
            _ => out.push(c),
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

/// Plain text of a content value from the core (parts, strings, masks), as
/// in the web app's `contentText`.
pub fn content_text(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Null => String::new(),
        Value::String(s) => html_text(s),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(a) => a
            .iter()
            .map(content_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(o) => {
            if o.contains_key("html") || o.contains_key("label") {
                let t = o.get("html").map(content_text).unwrap_or_default();
                match o.get("label").and_then(Value::as_str) {
                    Some(l) => format!("{l}: {t}"),
                    None => t,
                }
            } else if let Some(a) = o.get("answer") {
                content_text(a)
            } else {
                v.to_string()
            }
        }
    }
}

/// `.main`: a scrolling page with the centered column (760 px; wide 1080).
pub fn page(id: &'static str, wide: bool, column: Div) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .child(
            div().w_full().flex().justify_center().child(
                column
                    .w_full()
                    .max_w(px(if wide { 1080.0 } else { 760.0 }))
                    .px(px(24.0))
                    .pt(px(32.0))
                    .pb(px(64.0))
                    .flex()
                    .flex_col()
                    .gap(px(24.0)),
            ),
        )
}

/// `.page-head`: the title and the screen's actions.
pub fn page_head(name: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(16.0))
        .child(title(name, p).flex_1())
}

/// `.setting`: name and hint on the left, the control on the right.
pub fn setting_row(
    name: impl Into<SharedString>,
    hint: Option<SharedString>,
    control: impl IntoElement,
    p: &Palette,
) -> Div {
    let mut label = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(2.0))
        .child(text(name, 16.0, 22.0, FontWeight::MEDIUM, p.ink));
    if let Some(h) = hint {
        label = label.child(small(h, p));
    }
    div()
        .flex()
        .items_center()
        .gap(px(16.0))
        .min_h(px(32.0))
        .child(label)
        .child(control)
}

/// `.settings`: setting rows, 16 px apart with a rule between.
pub fn settings(rows: impl IntoIterator<Item = Div>, p: &Palette) -> Div {
    let mut list = div().flex().flex_col();
    for (i, row) in rows.into_iter().enumerate() {
        list = list.child(if i == 0 {
            row
        } else {
            row.mt(px(16.0))
                .pt(px(16.0))
                .border_t_1()
                .border_color(p.line)
        });
    }
    list
}

/// `.field--select`: the chosen option and a ▾. When `open`, the options
/// float below it; a click on the field or outside the options closes
/// them. The caller keeps which select is open.
pub fn select(
    id: impl Into<ElementId>,
    value: impl Into<SharedString>,
    width: f32,
    open: bool,
    on_open: OnOpen,
    options: Vec<(SharedString, bool, OnClick)>,
    p: &Palette,
) -> Div {
    let toggle = on_open.clone();
    let edge = p.ink3;
    let id = id.into();
    let field = div()
        .debug_selector(|| format!("select {id}"))
        .id(id)
        .w(px(width))
        .h(px(44.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .bg(p.surface)
        .border_1()
        .border_color(if open { p.ink3 } else { p.line_strong })
        .rounded(px(10.0))
        .cursor_pointer()
        .hover(move |s| s.border_color(edge))
        .child(
            text(value, 16.0, 24.0, FontWeight::NORMAL, p.ink)
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap(),
        )
        .child(text("▾", 12.0, 16.0, FontWeight::NORMAL, p.ink3))
        .on_click(move |_, window, cx| toggle(&!open, window, cx));
    let mut root = div().flex().flex_col().flex_none().child(field);
    if open {
        let mut menu = div()
            .id("options")
            .occlude()
            .mt(px(4.0))
            .min_w(px(width))
            .max_h(px(320.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(4.0))
            .bg(p.surface)
            .border_1()
            .border_color(p.line_strong)
            .rounded(px(10.0))
            .shadow(shadow(p))
            .on_mouse_down_out(move |_, window, cx| on_open(&false, window, cx));
        for (i, (label, chosen, handler)) in options.into_iter().enumerate() {
            let hover = p.hover;
            menu = menu.child(
                div()
                    .debug_selector(|| format!("option {i}"))
                    .id(("option", i))
                    .h(px(36.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .when(chosen, |d| d.bg(hover))
                    .hover(move |s| s.bg(hover))
                    .child(
                        text(
                            label,
                            15.0,
                            20.0,
                            if chosen {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            },
                            p.ink,
                        )
                        .whitespace_nowrap(),
                    )
                    .on_click(handler),
            );
        }
        root = root.child(
            deferred(anchored().snap_to_window_with_margin(px(8.0)).child(menu)).with_priority(1),
        );
    }
    root
}

/// `.btn--xl.btn--answer`: Show answer, with its key.
pub fn reveal_button(p: &Palette) -> Stateful<Div> {
    button("reveal", "", Btn::Solid, Size::Xl, p)
        .w_full()
        .child(text(
            "Show answer",
            17.0,
            20.0,
            FontWeight::SEMIBOLD,
            p.bg,
        ))
        .child(kbd("Space", p, true))
}

/// `.grades`: Again, Hard, Good, Easy (keys 1–4); Good is the solid, wider
/// button. `next`: the next interval under each grade's label.
pub fn grade_bar(next: Option<[String; 4]>, on_grade: OnGrade, p: &Palette) -> Div {
    use inza_core::sched::Grade;
    let buttons = Grade::ALL.into_iter().enumerate().map(|(i, grade)| {
        let n = grade.as_number();
        let label = match grade {
            Grade::Again => "Again",
            Grade::Hard => "Hard",
            Grade::Good => "Good",
            Grade::Easy => "Easy",
        };
        let good = grade == Grade::Good;
        // `.grade--*`: the label tone, and the fill while pressed.
        let (tone, fill, fill_edge, on) = match grade {
            Grade::Again => (p.again_ink, p.again, p.again_press, p.on_again),
            Grade::Hard => (p.hard_ink, p.hard, p.hard_press, p.on_hard),
            Grade::Good => (p.on_good, p.good_press, p.good_press, p.on_good),
            Grade::Easy => (p.easy_ink, p.easy, p.easy_press, p.on_easy),
        };
        let (face, edge, sub, hover) = if good {
            (p.good, p.good, p.on_good, p.good_press)
        } else {
            (p.surface, p.line_strong, p.ink2, p.hover)
        };
        let on_grade = on_grade.clone();
        div()
            .id(("grade", n as usize))
            .relative()
            .h(px(56.0))
            .flex_basis(px(0.0))
            .flex_grow(if good { 1.4 } else { 1.0 })
            .min_w(px(0.0))
            .px(px(6.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(2.0))
            .bg(face)
            .border_1()
            .border_color(edge)
            .rounded(px(10.0))
            .shadow(shadow(p))
            .text_color(tone)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(fill).border_color(fill_edge).text_color(on))
            .child(
                div()
                    .absolute()
                    .top(px(5.0))
                    .left(px(8.0))
                    .font_family(FONT_MONO)
                    .text_size(px(11.0))
                    .text_color(sub.opacity(0.6))
                    .child(n.to_string()),
            )
            .child(
                div()
                    .font_family(FONT_UI)
                    .text_size(px(16.0))
                    .line_height(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .child(label),
            )
            .when_some(next.as_ref().map(|n| n[i].clone()), |b, ivl| {
                b.child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(12.0))
                        .line_height(px(16.0))
                        .text_color(sub)
                        .whitespace_nowrap()
                        .child(ivl),
                )
            })
            .on_click(move |_, window, cx| on_grade(grade, window, cx))
    });
    div().flex().w_full().gap(px(8.0)).children(buttons)
}
