//! The card painter: draws an inza-render [`Card`] with GPUI elements.
//!
//! Sizes and spacing follow `design-system/components.css` (`.card`,
//! `.card__face`, `.t-card-*`, `.legend`, `.btn`) and match the iOS and
//! Android painters, so the shared screenshot set lines up.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::*;
use inza_math::MathLayout;
use inza_render::{
    Baseline, Block, BlockAttrs, Card, DefinitionKind, DiffKind, Dir, Field, FrontSize, Inline,
    MaskNode, MaskState, MediaKind, MediaPlacement, MediaSlot, NoteType, OcclusionNode, PartNode,
    Section, Shape, Style, TableCell, TypedComparison,
};

use crate::text::{self, Align, Item, Lru, Para, RichText, Run};
use crate::theme::{FONT_CARD, FONT_MONO, Palette};
use crate::ui::{self, Badge};

/// A callback that opens or closes the hint.
pub type Toggle = Rc<dyn Fn(&mut Window, &mut App)>;

/// A callback that plays the audio or video with this asset path.
pub type Play = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// What the painter needs besides the card tree.
pub struct Ctx {
    pub p: Palette,
    /// Width of the card face content, for images and occlusion.
    pub width: f32,
    pub hint_open: bool,
    pub on_toggle_hint: Option<Toggle>,
    /// The live fields of the typed answers, by slot. A whole-field slot
    /// (`Section::TypedInput`) draws its field in place; the fields of
    /// slots inside the text (a typed cloze) go below the front, and the
    /// text shows what they hold.
    pub inputs: Vec<(u32, Entity<InputState>)>,
    /// What each typed field holds, by slot.
    pub typed: HashMap<u32, String>,
    /// Comparisons for the typed results on a back.
    pub comparisons: HashMap<u32, TypedComparison>,
    /// Decoded images by asset path (`MediaSlot::src`). A missing entry
    /// draws a placeholder of the image's size.
    pub images: HashMap<String, Arc<RenderImage>>,
    /// Plays audio and video; without it the buttons are inert.
    pub on_play: Option<Play>,
    /// Table cells the face may still draw ([`MAX_CELLS`]).
    pub cells_left: Cell<u32>,
}

/// The most table cells one card face draws. A note of 450 KB holds
/// 90 000 cells; laid out in a grid each frame, they took 2 s per frame
/// and over 1 GB (release build). Cells past it are left out with a
/// line that says how many.
pub const MAX_CELLS: u32 = 2000;

impl Ctx {
    /// A painter context with no live parts (screenshots, previews).
    pub fn plain(p: Palette, width: f32) -> Ctx {
        Ctx {
            p,
            width,
            hint_open: false,
            on_toggle_hint: None,
            inputs: Vec::new(),
            typed: HashMap::new(),
            comparisons: HashMap::new(),
            images: HashMap::new(),
            on_play: None,
            cells_left: Cell::new(MAX_CELLS),
        }
    }
}

/// The text style a block inherits.
#[derive(Clone)]
struct Env {
    size: f32,
    weight: FontWeight,
    mono: bool,
    color: Hsla,
    line_height: f32,
    align: Align,
    rtl: bool,
    /// The direction is given (a part's language or a `dir` attribute), so
    /// paragraphs do not guess it from their first strong character.
    dir_set: bool,
    /// Block columns this block is inside ([`MAX_NEST`]).
    depth: u8,
}

impl Env {
    fn with(&self, attrs: &BlockAttrs) -> Env {
        self.with_dir(attrs.dir)
    }

    fn with_dir(&self, dir: Option<Dir>) -> Env {
        let mut env = self.clone();
        match dir {
            Some(Dir::Rtl) => (env.rtl, env.dir_set) = (true, true),
            Some(Dir::Ltr) => (env.rtl, env.dir_set) = (false, true),
            _ => {}
        }
        env
    }
}

fn family(mono: bool) -> &'static str {
    if mono { FONT_MONO } else { FONT_CARD }
}

/// A column whose children are separated by individual gaps.
fn stack(items: Vec<(f32, AnyElement)>) -> Div {
    let mut col = div().flex().flex_col().w_full();
    for (i, (gap, el)) in items.into_iter().enumerate() {
        col = col.child(if i == 0 {
            div().child(el)
        } else {
            div().pt(px(gap)).child(el)
        });
    }
    col
}

fn rule(p: &Palette) -> AnyElement {
    div().w_full().h(px(1.0)).bg(p.line).into_any_element()
}

/// The card face: front, note media, answer, personal (DECK_DESIGN §8).
pub fn face(card: &Card, ctx: &Ctx) -> AnyElement {
    let p = &ctx.p;
    let mut items: Vec<(f32, AnyElement)> = Vec::new();
    for section in &card.front {
        items.push((20.0, section_view(section, false, card, ctx)));
    }
    let inline_fields: Vec<_> = ctx
        .inputs
        .iter()
        .filter(|(slot, _)| {
            !card
                .front
                .iter()
                .any(|s| matches!(s, Section::TypedInput { slot: s } if s == slot))
        })
        .map(|(_, input)| typed_field(input, ctx))
        .collect();
    if !inline_fields.is_empty() {
        let col = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .children(inline_fields);
        items.push((20.0, col.into_any_element()));
    }
    if !card.note_media.is_empty() {
        let row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(px(12.0))
            .children(card.note_media.iter().map(|m| media(m, ctx)));
        items.push((20.0, row.into_any_element()));
    }
    if !card.answer.is_empty() {
        items.push((24.0, rule(p)));
        for (i, section) in card.answer.iter().enumerate() {
            items.push((
                if i == 0 { 20.0 } else { 16.0 },
                section_view(section, true, card, ctx),
            ));
        }
    }
    if !card.personal.is_empty() {
        items.push((24.0, rule(p)));
        let env = Env {
            size: 16.0,
            weight: FontWeight::NORMAL,
            mono: false,
            color: p.ink2,
            line_height: 1.5,
            align: Align::Center,
            rtl: false,
            dir_set: false,
            depth: 0,
        };
        items.push((16.0, parts(&card.personal, &env, ctx)));
    }
    stack(items).into_any_element()
}

fn env_for(field: Field, answer_area: bool, front_size: FrontSize, p: &Palette) -> Env {
    let base = Env {
        size: 26.0,
        weight: FontWeight::NORMAL,
        mono: false,
        color: p.ink,
        line_height: 38.0 / 26.0,
        align: Align::Center,
        rtl: false,
        dir_set: false,
        depth: 0,
    };
    match (field, answer_area) {
        (Field::Hint | Field::Extra, _) => Env {
            size: 18.0,
            color: p.ink2,
            line_height: 1.45,
            ..base
        },
        // `.t-card-answer`: 500 22/30.
        (_, true) => Env {
            size: 22.0,
            weight: FontWeight::MEDIUM,
            line_height: 30.0 / 22.0,
            ..base
        },
        // The size role comes from the core (`Card::front_size`), so every
        // painter sizes the same card the same way; the back keeps the
        // front's role, so the front does not jump on the reveal.
        (_, false) => match front_size {
            // `.t-card-word`: 500 72/1.2.
            FrontSize::Word => Env {
                size: 72.0,
                weight: FontWeight::MEDIUM,
                line_height: 1.2,
                ..base
            },
            // `.t-card-sentence`: 400 26/38.
            FrontSize::Sentence => base,
            // Card body text (the web reference: 400 20/30).
            FrontSize::Normal => Env {
                size: 20.0,
                line_height: 1.5,
                ..base
            },
        },
    }
}

fn plain_text(inline: &Inline) -> String {
    match inline {
        Inline::Text { text, .. } => text.clone(),
        Inline::LineBreak => "\n".into(),
        Inline::Ruby { base, .. } => base.iter().map(plain_text).collect(),
        Inline::Math { mathml, .. } => mathml.clone(),
        Inline::ClozeHole { text, .. } => text.clone(),
        Inline::Input { .. } => String::new(),
    }
}

fn section_view(section: &Section, answer_area: bool, card: &Card, ctx: &Ctx) -> AnyElement {
    let p = &ctx.p;
    match section {
        Section::Content {
            field,
            collapsed,
            parts: list,
        } => {
            let env = env_for(*field, answer_area, card.front_size, p);
            let content = parts(list, &env, ctx);
            if *collapsed {
                hint(content, ctx)
            } else {
                content
            }
        }
        Section::Occlusion { occlusion } => div()
            .flex()
            .justify_center()
            .child(occlusion_view(occlusion, ctx))
            .into_any_element(),
        Section::TypedInput { slot } => {
            let field: AnyElement = match ctx.inputs.iter().find(|(s, _)| s == slot) {
                Some((_, input)) => typed_field(input, ctx),
                None => div()
                    .w(px(ctx.width.min(420.0)))
                    .h(px(44.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.line_strong)
                    .rounded(px(10.0))
                    .child(ui::text(
                        "Type the answer",
                        18.0,
                        25.0,
                        FontWeight::NORMAL,
                        p.ink3,
                    ))
                    .into_any_element(),
            };
            div()
                .flex()
                .justify_center()
                .child(field)
                .into_any_element()
        }
        Section::TypedResults { slots } => {
            let mut col = div().flex().flex_col().items_center().gap(px(12.0));
            for slot in slots {
                let expected = card
                    .typed
                    .iter()
                    .find(|s| s.slot == *slot)
                    .and_then(|s| s.expected.clone());
                col = col.child(typed_result(expected, ctx.comparisons.get(slot), p));
            }
            col.into_any_element()
        }
    }
}

/// The live field of a typed answer.
fn typed_field(input: &Entity<InputState>, ctx: &Ctx) -> AnyElement {
    div()
        .w(px(ctx.width.min(420.0)))
        .font_family(FONT_CARD)
        .text_size(px(20.0))
        .child(Input::new(input).h(px(44.0)))
        .into_any_element()
}

/// A collapsed section: a ghost button (`.btn--ghost.btn--sm`) that opens it.
fn hint(content: AnyElement, ctx: &Ctx) -> AnyElement {
    let p = &ctx.p;
    let open = ctx.hint_open;
    let mut button = div()
        .id("hint-toggle")
        .h(px(36.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .rounded(px(10.0))
        .cursor_pointer()
        .hover(|s| s.bg(p.hover))
        .child(chevron(open, p.ink2))
        .child(ui::text(
            if open { "Hide hint" } else { "Show hint" },
            14.0,
            20.0,
            FontWeight::MEDIUM,
            p.ink2,
        ));
    if let Some(toggle) = ctx.on_toggle_hint.clone() {
        button = button.on_click(move |_, window, cx| toggle(window, cx));
    }
    let mut col = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .child(button);
    if open {
        col = col.child(content);
    }
    col.into_any_element()
}

fn chevron(open: bool, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let o = b.origin;
            let pt = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));
            let mut path = PathBuilder::stroke(px(1.6));
            if open {
                path.move_to(pt(1.5, 3.5));
                path.line_to(pt(5.0, 7.0));
                path.line_to(pt(8.5, 3.5));
            } else {
                path.move_to(pt(3.5, 1.5));
                path.line_to(pt(7.0, 5.0));
                path.line_to(pt(3.5, 8.5));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(10.0))
    .h(px(10.0))
}

fn parts(list: &[PartNode], env: &Env, ctx: &Ctx) -> AnyElement {
    stack(
        list.iter()
            .map(|part| (14.0, part_view(part, env, ctx)))
            .collect(),
    )
    .into_any_element()
}

/// Short runs of text center like `.card__face`; anything structured reads
/// from the leading edge.
fn is_simple(blocks: &[Block]) -> bool {
    let mut length = 0;
    for block in blocks {
        match block {
            Block::Paragraph { inlines, .. } | Block::Heading { inlines, .. } => {
                length += inlines
                    .iter()
                    .map(plain_text)
                    .map(|t| t.chars().count())
                    .sum::<usize>();
            }
            Block::Math { .. } => {}
            _ => return false,
        }
    }
    length <= 140
}

fn is_rtl_text(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF))
}

fn part_view(part: &PartNode, base: &Env, ctx: &Ctx) -> AnyElement {
    let mut env = base.with_dir(part.dir);
    let centered = is_simple(&part.blocks);
    env.align = if centered {
        Align::Center
    } else {
        Align::Start
    };
    let mut items: Vec<(f32, AnyElement)> = Vec::new();
    if let Some(label) = &part.label {
        let l = ui::legend(label.clone(), &ctx.p);
        let row = if centered {
            div().flex().justify_center().child(l)
        } else {
            div().child(l)
        };
        items.push((0.0, row.into_any_element()));
    }
    let blocks = (!part.blocks.is_empty()).then(|| blocks_col(&part.blocks, &env, ctx, centered));
    let beside: Vec<&MediaSlot> = part
        .media
        .iter()
        .filter(|m| m.placement == MediaPlacement::BesideText)
        .collect();
    let below: Vec<&MediaSlot> = part
        .media
        .iter()
        .filter(|m| m.placement != MediaPlacement::BesideText)
        .collect();
    let gap = if items.is_empty() { 0.0 } else { 4.0 };
    match (blocks, beside.is_empty()) {
        (Some(blocks), false) => {
            let mut row = div().flex().flex_row().items_center().gap(px(10.0));
            row = if centered {
                row.justify_center()
                    .child(div().flex_shrink(1.0).min_w(px(0.0)).child(blocks))
            } else {
                row.child(div().flex_1().min_w(px(0.0)).child(blocks))
            };
            row = row.children(beside.iter().map(|m| media(m, ctx)));
            items.push((gap, row.into_any_element()));
        }
        (Some(blocks), true) => items.push((gap, blocks.into_any_element())),
        (None, false) => {
            let row = div()
                .flex()
                .flex_wrap()
                .gap(px(12.0))
                .justify_center()
                .children(beside.iter().map(|m| media(m, ctx)));
            items.push((gap, row.into_any_element()));
        }
        (None, true) => {}
    }
    if !below.is_empty() {
        let mut row = div().flex().flex_row().flex_wrap().gap(px(12.0));
        if centered || part.blocks.is_empty() {
            row = row.justify_center();
        }
        row = row.children(below.iter().map(|m| media(m, ctx)));
        items.push((
            if items.is_empty() { 0.0 } else { 12.0 },
            row.into_any_element(),
        ));
    }
    stack(items).into_any_element()
}

/// Block columns nest at most this deep on screen. Deeper markup (the
/// validator allows 64 levels of elements) shows its paragraphs, code, and
/// math in one column, without the quote bars, list markers, and cells
/// around them: each level is several nested elements, and GPUI lays them
/// out recursively on the main thread, whose stack is 1 MB on Windows.
const MAX_NEST: u8 = 8;

fn blocks_col(blocks: &[Block], env: &Env, ctx: &Ctx, centered: bool) -> Div {
    let mut col = div().flex().flex_col().w_full().gap(px(env.size * 0.5));
    if centered {
        col = col.items_center();
    }
    let mut env = env.clone();
    env.depth += 1;
    if env.depth > MAX_NEST {
        let mut leaves = Vec::new();
        leaf_blocks(blocks, &mut leaves);
        return col.children(leaves.into_iter().map(|b| block(b, &env, ctx, centered)));
    }
    col.children(blocks.iter().map(|b| block(b, &env, ctx, centered)))
}

/// The blocks inside `blocks` that hold no other blocks, in order.
fn leaf_blocks<'a>(blocks: &'a [Block], out: &mut Vec<&'a Block>) {
    for b in blocks {
        match b {
            Block::Blockquote { blocks, .. } | Block::Div { blocks, .. } => {
                leaf_blocks(blocks, out)
            }
            Block::List { items, .. } => {
                for i in items {
                    leaf_blocks(&i.blocks, out);
                }
            }
            Block::DefinitionList { entries, .. } => {
                for e in entries {
                    leaf_blocks(&e.blocks, out);
                }
            }
            Block::Table {
                caption,
                head,
                body,
                foot,
                ..
            } => {
                leaf_blocks(caption, out);
                for row in head.iter().chain(body).chain(foot) {
                    for cell in &row.cells {
                        leaf_blocks(&cell.blocks, out);
                    }
                }
            }
            _ => out.push(b),
        }
    }
}

fn block(block: &Block, env: &Env, ctx: &Ctx, centered: bool) -> AnyElement {
    let p = &ctx.p;
    match block {
        Block::Paragraph { inlines, attrs } => paragraph(inlines, &env.with(attrs), ctx),
        Block::Heading {
            level,
            inlines,
            attrs,
        } => {
            let sizes = [32.0, 28.0, 24.0, 20.0, 18.0, 16.0];
            let mut e = env.with(attrs);
            e.size = sizes[(*level as usize).clamp(1, 6) - 1];
            e.weight = FontWeight::BOLD;
            e.line_height = 1.25;
            paragraph(inlines, &e, ctx)
        }
        Block::Blockquote { blocks, attrs } => {
            let mut e = env.with(attrs);
            e.color = p.ink2;
            e.align = Align::Start;
            let bar = div()
                .w(px(3.0))
                .flex_none()
                .rounded(px(1.5))
                .bg(p.line_strong);
            let content = div()
                .flex_1()
                .min_w(px(0.0))
                .child(blocks_col(blocks, &e, ctx, false));
            let row = div().flex().flex_row().w_full().gap(px(13.0));
            if e.rtl {
                row.child(content).child(bar).into_any_element()
            } else {
                row.child(bar).child(content).into_any_element()
            }
        }
        Block::Div { blocks, attrs } => {
            blocks_col(blocks, &env.with(attrs), ctx, centered).into_any_element()
        }
        Block::CodeBlock { inlines, attrs, .. } => {
            let mut e = env.with(attrs);
            e.mono = true;
            e.size = 15.0;
            e.weight = FontWeight::NORMAL;
            e.line_height = 22.0 / 15.0;
            e.align = Align::Start;
            e.rtl = false;
            e.color = p.ink;
            let mut items = inline_items(inlines, &e, ctx);
            // A trailing newline in `pre` makes no extra line.
            if let Some(Item::Text(text, _)) = items.last_mut() {
                while text.ends_with('\n') {
                    text.pop();
                }
            }
            let text = RichText::new(items, para(&e, false));
            div()
                .id(SharedString::from(format!("code-{:p}", block)))
                .w_full()
                .bg(p.sunk)
                .rounded(px(8.0))
                .p(px(12.0))
                .overflow_x_scroll()
                .child(div().flex_none().child(text))
                .into_any_element()
        }
        Block::List { items, attrs, .. } => {
            let mut e = env.with(attrs);
            e.align = Align::Start;
            if e.size > 22.0 {
                e.size = 22.0;
                e.line_height = 1.4;
            }
            let widest = items
                .iter()
                .map(|i| i.marker.chars().count())
                .max()
                .unwrap_or(0) as f32;
            let gutter = (e.size * 0.9).max(widest * e.size * 0.62);
            let mut col = div().flex().flex_col().w_full().gap(px(e.size * 0.25));
            for item in items {
                let ie = e.with(&item.attrs);
                let mut marker_env = ie.clone();
                marker_env.color = p.ink2;
                marker_env.align = if ie.rtl { Align::Start } else { Align::End };
                let marker = div().w(px(gutter)).flex_none().child(RichText::new(
                    vec![Item::Text(
                        item.marker.clone(),
                        run_for(&Style::default(), &marker_env, p),
                    )],
                    para(&marker_env, false),
                ));
                let content =
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(blocks_col(&item.blocks, &ie, ctx, false));
                let row = div().flex().flex_row().w_full().gap(px(8.0));
                col = col.child(if ie.rtl {
                    row.child(content).child(marker)
                } else {
                    row.child(marker).child(content)
                });
            }
            col.into_any_element()
        }
        Block::DefinitionList { entries, attrs } => {
            let mut e = env.with(attrs);
            e.align = Align::Start;
            if e.size > 22.0 {
                e.size = 22.0;
                e.line_height = 1.4;
            }
            let mut items: Vec<(f32, AnyElement)> = Vec::new();
            for entry in entries {
                let mut ee = e.with(&entry.attrs);
                match entry.kind {
                    DefinitionKind::Term => {
                        ee.weight = FontWeight::BOLD;
                        items.push((
                            e.size * 0.5,
                            blocks_col(&entry.blocks, &ee, ctx, false).into_any_element(),
                        ));
                    }
                    DefinitionKind::Description => items.push((
                        e.size * 0.2,
                        div()
                            .pl(px(24.0))
                            .child(blocks_col(&entry.blocks, &ee, ctx, false))
                            .into_any_element(),
                    )),
                }
            }
            stack(items).into_any_element()
        }
        Block::Table {
            caption,
            head,
            body,
            foot,
            columns,
            attrs,
        } => {
            let mut e = env.with(attrs);
            e.size = e.size.min(18.0);
            e.line_height = 1.4;
            e.align = Align::Start;
            let rows: Vec<_> = head.iter().chain(body).chain(foot).collect();
            // The grid line of each row: a row where no cell starts has
            // no height of its own and takes no line, so empty rows do
            // not make grid tracks.
            let mut line = Vec::with_capacity(rows.len() + 1);
            let mut n = 1i16;
            for row in &rows {
                line.push(n);
                if !row.cells.is_empty() {
                    n = n.saturating_add(1);
                }
            }
            line.push(n);
            let (mut cells, mut cut, mut width) = (Vec::new(), 0u32, 1u32);
            for (r, row) in rows.iter().enumerate() {
                for cell in &row.cells {
                    let Some(left) = ctx.cells_left.get().checked_sub(1) else {
                        cut += 1;
                        continue;
                    };
                    ctx.cells_left.set(left);
                    let end = (r + cell.rowspan.max(1) as usize).min(rows.len());
                    let span = (line[end] - line[r]).max(1) as u16;
                    width = width.max(cell.column + cell.colspan.max(1));
                    let env = e.with(&row.attrs);
                    cells.push(table_cell(cell, (line[r], span), cells.len(), &env, ctx));
                }
            }
            let grid = div()
                .grid()
                .grid_cols(width.min(*columns).max(1).min(u16::MAX as u32) as u16)
                .w_full()
                .border_t_1()
                .border_l_1()
                .border_color(p.line)
                .children(cells);
            let mut col = div().flex().flex_col().w_full().gap(px(8.0));
            if !caption.is_empty() {
                let mut ce = e.clone();
                ce.size = 14.0;
                ce.color = p.ink3;
                ce.align = Align::Center;
                col = col.child(blocks_col(caption, &ce, ctx, true));
            }
            col = col.child(grid);
            if cut > 0 {
                let text = match cut {
                    1 => "1 more cell of this table is not shown.".to_string(),
                    n => format!(
                        "{} more cells of this table are not shown.",
                        crate::format::number(n)
                    ),
                };
                col = col.child(
                    ui::text(text, 14.0, 20.0, FontWeight::NORMAL, p.ink3)
                        .debug_selector(|| "table-cut".into()),
                );
            }
            col.into_any_element()
        }
        Block::Math {
            mathml,
            style,
            attrs,
        } => {
            let e = env.with(attrs);
            let run = run_for(style, &e, p);
            let mut me = e.clone();
            me.align = Align::Center;
            // Centered; wider than the card (a big matrix), it scrolls
            // sideways like a code block.
            div()
                .id(SharedString::from(format!("math-{:p}", block)))
                .debug_selector(|| "math".into())
                .flex()
                .w_full()
                .overflow_x_scroll()
                .child(
                    div()
                        .debug_selector(|| "math-content".into())
                        .flex()
                        .flex_none()
                        .min_w_full()
                        .justify_center()
                        .child(RichText::new(
                            vec![math_item(mathml, &run, p, true)],
                            para(&me, false),
                        )),
                )
                .into_any_element()
        }
        Block::Rule => rule(p),
    }
}

/// A table cell at grid row line `row.0`, `row.1` rows tall.
fn table_cell(cell: &TableCell, row: (i16, u16), index: usize, env: &Env, ctx: &Ctx) -> AnyElement {
    let p = &ctx.p;
    let mut e = env.with(&cell.attrs);
    if cell.header {
        e.weight = FontWeight::BOLD;
        e.align = Align::Center;
    }
    let mut d = div()
        .debug_selector(|| format!("table-cell {index}"))
        .col_start(cell.column as i16 + 1)
        .col_span(cell.colspan.max(1) as u16)
        .row_start(row.0)
        .row_span(row.1)
        .border_r_1()
        .border_b_1()
        .border_color(p.line)
        .px(px(10.0))
        .py(px(6.0))
        .child(blocks_col(&cell.blocks, &e, ctx, cell.header));
    if cell.header {
        d = d.bg(p.sunk);
    }
    d.into_any_element()
}

fn para(env: &Env, wrap: bool) -> Para {
    Para {
        align: env.align,
        rtl: env.rtl,
        wrap,
        size: env.size,
        line_height: env.line_height,
    }
}

fn paragraph(inlines: &[Inline], env: &Env, ctx: &Ctx) -> AnyElement {
    let mut env = env.clone();
    if !env.dir_set {
        let text: String = inlines.iter().map(plain_text).collect();
        env.rtl = is_rtl_text(&text);
    }
    RichText::new(inline_items(inlines, &env, ctx), para(&env, true)).into_any_element()
}

/// The run of a text node with this style.
fn run_for(style: &Style, env: &Env, p: &Palette) -> Run {
    let mut size = env.size;
    if style.small {
        size *= 0.8;
    }
    if style.baseline != Baseline::Normal {
        size *= 0.75;
    }
    let mono_run = style.code || style.kbd || style.samp;
    if mono_run && !env.mono {
        size *= 0.88;
    }
    let bold = style.bold || style.cloze.as_ref().is_some_and(|c| c.active) || style.kbd;
    let italic = style.italic || style.var;
    let mut f = font(family(mono_run || env.mono));
    f.weight = if bold { FontWeight::BOLD } else { env.weight };
    if italic {
        f.style = FontStyle::Italic;
    }
    let mut color = env.color;
    if let Some(c) = style.highlight.and_then(|k| p.highlight(k)) {
        color = c;
    }
    if let Some(name) = style.color {
        color = p.content_text(name);
    }
    if style.cloze.as_ref().is_some_and(|c| c.active) {
        color = p.orange_ink;
    }
    let (background, background_radius) = if let Some(name) = style.background {
        (Some(p.content_background(name)), 2.0)
    } else if style.mark {
        (Some(p.mark()), 2.0)
    } else if mono_run && !env.mono {
        (Some(p.sunk), 4.0)
    } else {
        (None, 0.0)
    };
    Run {
        font: f,
        size,
        color,
        background,
        background_radius,
        underline: style.underline || style.inserted || style.link.is_some(),
        strike: style.strike || style.deleted,
        shift: match style.baseline {
            Baseline::Super => env.size * 0.35,
            Baseline::Sub => -env.size * 0.15,
            Baseline::Normal => 0.0,
        },
        link: style.link.clone().map(SharedString::from),
    }
}

thread_local! {
    /// Math laid out in recent frames, by source and size.
    static MATH: RefCell<Lru<u64, Result<Rc<MathLayout>, String>>> = RefCell::new(Lru::new(512));
}

fn math_item(mathml: &str, run: &Run, p: &Palette, display: bool) -> Item {
    let source = if display && !mathml.contains("display=") {
        mathml.replacen("<math", "<math display=\"block\"", 1)
    } else {
        mathml.to_string()
    };
    let key = text::key(&(&source, run.size.to_bits()));
    let layout = MATH.with_borrow_mut(|cache| {
        cache.get_or_insert_with(key, || {
            inza_math::layout(&source, run.size)
                .map(Rc::new)
                .map_err(|e| e.to_string())
        })
    });
    match layout {
        Ok(layout) => Item::Math {
            key,
            layout,
            color: run.color,
            fallback: font(FONT_CARD),
        },
        Err(err) => {
            let mut r = run.clone();
            r.font = font(FONT_MONO);
            r.size = (run.size * 0.55).max(11.0);
            r.color = p.ink3;
            r.background = Some(p.sunk);
            Item::Text(format!("[math: {err}]"), r)
        }
    }
}

fn inline_items(inlines: &[Inline], env: &Env, ctx: &Ctx) -> Vec<Item> {
    let p = &ctx.p;
    let mut out = Vec::new();
    for inline in inlines {
        match inline {
            Inline::Text { text, style } => {
                out.push(Item::Text(text.clone(), run_for(style, env, p)))
            }
            Inline::LineBreak => out.push(Item::Break),
            Inline::Ruby { base, annotation } => {
                let base_runs: Vec<(String, Run)> = base
                    .iter()
                    .flat_map(|i| inline_items(std::slice::from_ref(i), env, ctx))
                    .filter_map(|item| match item {
                        Item::Text(t, r) => Some((t, r)),
                        _ => None,
                    })
                    .collect();
                // `rt`: 0.32em (0.3em at the word size), 500, ink-2; a
                // style of its own (a shown cloze, a color) wins.
                let mut ann_env = env.clone();
                ann_env.size = (env.size * if env.size >= 60.0 { 0.3 } else { 0.32 }).max(11.0);
                ann_env.weight = FontWeight::MEDIUM;
                ann_env.color = p.ink2;
                let annotation_runs = annotation
                    .iter()
                    .map(|i| match i {
                        Inline::Text { text, style } => (text.clone(), run_for(style, &ann_env, p)),
                        other => (plain_text(other), run_for(&Style::default(), &ann_env, p)),
                    })
                    .collect();
                out.push(Item::Ruby {
                    base: base_runs,
                    annotation: annotation_runs,
                });
            }
            Inline::Math { mathml, style } => {
                out.push(math_item(mathml, &run_for(style, env, p), p, false))
            }
            Inline::ClozeHole { text, .. } => {
                let mut run = run_for(&Style::default(), env, p);
                run.font.weight = FontWeight::BOLD;
                run.color = p.orange_ink;
                out.push(Item::Text(text.clone(), run));
            }
            Inline::Input {
                slot, placeholder, ..
            } => out.push(Item::Field {
                text: ctx.typed.get(slot).cloned(),
                placeholder: placeholder.clone().unwrap_or_default(),
                run: run_for(&Style::default(), env, p),
                placeholder_color: p.ink3,
                fill: p.surface,
                border: p.line_strong,
            }),
        }
    }
    out
}

fn typed_result(
    expected: Option<String>,
    comparison: Option<&TypedComparison>,
    p: &Palette,
) -> AnyElement {
    let env = Env {
        size: 22.0,
        weight: FontWeight::MEDIUM,
        mono: false,
        color: p.ink,
        line_height: 30.0 / 22.0,
        align: Align::Center,
        rtl: false,
        dir_set: false,
        depth: 0,
    };
    let base = run_for(&Style::default(), &env, p);
    let line = |items: Vec<Item>| RichText::new(items, para(&env, true));
    let mut col = div().flex().flex_col().items_center().gap(px(2.0));
    let Some(c) = comparison else {
        return col
            .child(ui::legend("Answer", p))
            .child(line(vec![Item::Text(
                expected.unwrap_or_else(|| "—".into()),
                base,
            )]))
            .into_any_element();
    };
    if c.correct {
        let mut good = base.clone();
        good.color = p.good_ink;
        return col
            .child(ui::legend("Typed · correct", p))
            .child(line(vec![Item::Text(format!("✓ {}", c.typed), good)]))
            .into_any_element();
    }
    let mut typed = Vec::new();
    let mut answer = Vec::new();
    for seg in &c.segments {
        match seg.kind {
            DiffKind::Same => {
                typed.push(Item::Text(seg.text.clone(), base.clone()));
                answer.push(Item::Text(seg.text.clone(), base.clone()));
            }
            DiffKind::Extra => {
                let mut r = base.clone();
                r.color = p.again_ink;
                r.strike = true;
                r.background = Some(p.again.opacity(0.12));
                r.background_radius = 2.0;
                typed.push(Item::Text(seg.text.clone(), r));
            }
            DiffKind::Missing => {
                let mut r = base.clone();
                r.color = p.good_ink;
                r.underline = true;
                r.background = Some(p.good.opacity(0.12));
                r.background_radius = 2.0;
                answer.push(Item::Text(seg.text.clone(), r));
            }
        }
    }
    if typed.is_empty() {
        let mut r = base.clone();
        r.color = p.ink3;
        typed.push(Item::Text("—".into(), r));
    }
    col = col
        .child(ui::legend("Typed", p))
        .child(line(typed))
        .child(div().pt(px(8.0)).child(ui::legend("Answer", p)))
        .child(line(answer));
    col.into_any_element()
}

// ── Media ────────────────────────────────────────────────────────────────

fn play_triangle(size: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let o = b.origin;
            let mut path = PathBuilder::fill();
            path.move_to(point(o.x + px(size * 0.15), o.y));
            path.line_to(point(o.x + px(size), o.y + px(size / 2.0)));
            path.line_to(point(o.x + px(size * 0.15), o.y + px(size)));
            path.close();
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(size))
    .h(px(size))
    .flex_none()
}

/// A simple picture glyph: a frame with a mountain and a sun.
fn picture_icon(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let o = b.origin;
            let pt = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));
            let mut frame = PathBuilder::stroke(px(1.5));
            frame.add_polygon(
                &[pt(1.0, 3.0), pt(27.0, 3.0), pt(27.0, 23.0), pt(1.0, 23.0)],
                true,
            );
            let mut hill = PathBuilder::stroke(px(1.5));
            hill.move_to(pt(2.0, 20.0));
            hill.line_to(pt(10.0, 12.0));
            hill.line_to(pt(16.0, 18.0));
            hill.line_to(pt(20.0, 14.0));
            hill.line_to(pt(26.0, 20.0));
            for path in [frame, hill] {
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
            let sun: Vec<_> = (0..16)
                .map(|i| {
                    let a = i as f32 / 16.0 * std::f32::consts::TAU;
                    pt(20.0 + 2.2 * a.cos(), 8.5 + 2.2 * a.sin())
                })
                .collect();
            let mut sun_path = PathBuilder::fill();
            sun_path.add_polygon(&sun, true);
            if let Ok(path) = sun_path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(28.0))
    .h(px(26.0))
}

/// The drawn size of an image or video: its natural size (from the core,
/// else the decoded image), at most the content width and `max_h` tall
/// (`.cf-img`: max-width 100%, max-height 320px), keeping the aspect ratio.
fn fit(natural: Option<(f32, f32)>, fallback_aspect: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    let (w, h) = match natural {
        Some((w, h)) if w > 0.0 && h > 0.0 => (w, h),
        _ => (max_w, max_w * fallback_aspect),
    };
    let scale = (max_w / w).min(max_h / h).min(1.0);
    ((w * scale).round(), (h * scale).round())
}

fn slot_size(slot: &MediaSlot) -> Option<(f32, f32)> {
    Some((slot.width? as f32, slot.height? as f32))
}

fn media(slot: &MediaSlot, ctx: &Ctx) -> AnyElement {
    let p = &ctx.p;
    let on_play = ctx.on_play.clone();
    let src = slot.src.clone();
    let click = move |el: Stateful<Div>| match on_play {
        Some(play) => el
            .cursor_pointer()
            .on_click(move |_, window, cx| play(&src, window, cx)),
        None => el,
    };
    match slot.kind {
        // `.btn--sm`, pill: play icon and the label.
        MediaKind::Audio => {
            let mut b = div()
                .id(SharedString::from(format!("play-{}", slot.key)))
                .h(px(36.0))
                .min_w(px(36.0))
                .pl(px(12.0))
                .pr(px(if slot.label.is_some() { 14.0 } else { 12.0 }))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .bg(p.surface)
                .border_1()
                .border_color(p.line_strong)
                .rounded_full()
                .shadow(ui::shadow(p))
                .hover(|s| s.bg(p.hover))
                .child(play_triangle(10.0, p.ink));
            if let Some(label) = &slot.label {
                b = b.child(
                    ui::text(label.clone(), 14.0, 20.0, FontWeight::MEDIUM, p.ink)
                        .whitespace_nowrap(),
                );
            }
            click(b).into_any_element()
        }
        MediaKind::Image => {
            let image = ctx.images.get(&slot.src).cloned();
            let natural = slot_size(slot).or_else(|| {
                image.as_ref().map(|i| {
                    let s = i.size(0);
                    (s.width.0 as f32, s.height.0 as f32)
                })
            });
            let (w, h) = fit(natural, 0.75, ctx.width, 320.0);
            match image {
                Some(image) => img(ImageSource::Render(image))
                    .w(px(w))
                    .h(px(h))
                    .flex_none()
                    .rounded(px(10.0))
                    .into_any_element(),
                None => div()
                    .w(px(w))
                    .h(px(h.max(80.0)))
                    .flex_none()
                    .bg(p.sunk)
                    .rounded(px(10.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .px(px(16.0))
                    .child(picture_icon(p.ink3))
                    .child(
                        ui::text(
                            slot.alt.clone().unwrap_or_default(),
                            13.0,
                            18.0,
                            FontWeight::NORMAL,
                            p.ink3,
                        )
                        .text_center(),
                    )
                    .into_any_element(),
            }
        }
        MediaKind::Video => {
            let (w, h) = fit(slot_size(slot), 9.0 / 16.0, ctx.width.min(560.0), 320.0);
            let b = div()
                .id(SharedString::from(format!("play-{}", slot.key)))
                .w(px(w))
                .h(px(h))
                .flex_none()
                .bg(p.sunk)
                .rounded(px(10.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(
                    div()
                        .size(px(52.0))
                        .rounded_full()
                        .bg(p.surface)
                        .border_1()
                        .border_color(p.line_strong)
                        .flex()
                        .items_center()
                        .justify_center()
                        .pl(px(3.0))
                        .child(play_triangle(18.0, p.ink)),
                )
                .child(ui::text(
                    slot.label.clone().unwrap_or_else(|| "Video".into()),
                    13.0,
                    18.0,
                    FontWeight::NORMAL,
                    p.ink3,
                ));
            click(b).into_any_element()
        }
    }
}

// ── Occlusion ────────────────────────────────────────────────────────────

/// The occlusion image (a placeholder frame while the blob is not here) with every
/// mask drawn in its state:
/// - covered: an opaque grey fill with a thin outline,
/// - active: the same fill with a focus-orange outline (the asked mask),
/// - uncovered: nothing, except the asked mask after the reveal, which keeps
///   a dashed focus outline so the learner sees what was asked.
fn occlusion_view(node: &OcclusionNode, ctx: &Ctx) -> AnyElement {
    let p = ctx.p;
    let w = ctx.width.min(640.0);
    let aspect = if node.width > 0 && node.height > 0 {
        node.height as f32 / node.width as f32
    } else {
        0.75
    };
    let h = (w * aspect).round();
    let scale = if node.width > 0 {
        w / node.width as f32
    } else {
        1.0
    };
    let masks: Vec<MaskNode> = node.masks.clone();
    let overlay = canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            window.with_content_mask(Some(ContentMask { bounds: b }), |window| {
                for mask in &masks {
                    for shape in &mask.shapes {
                        paint_mask_shape(shape, mask, b.origin, scale, &p, window);
                    }
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .w(px(w))
    .h(px(h));
    let backdrop: AnyElement = match ctx.images.get(&node.src) {
        Some(image) => img(ImageSource::Render(image.clone()))
            .absolute()
            .top_0()
            .left_0()
            .w(px(w))
            .h(px(h))
            .into_any_element(),
        None => div()
            .absolute()
            .top(px(10.0))
            .left_0()
            .w(px(w))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.0))
            .child(picture_icon(p.ink3))
            .child(ui::text(
                node.alt.clone(),
                13.0,
                18.0,
                FontWeight::NORMAL,
                p.ink3,
            ))
            .into_any_element(),
    };
    div()
        .relative()
        .w(px(w))
        .h(px(h))
        .flex_none()
        .rounded(px(10.0))
        .overflow_hidden()
        .bg(p.sunk)
        .child(backdrop)
        .child(overlay)
        .into_any_element()
}

fn shape_points(shape: &Shape, origin: Point<Pixels>, scale: f32) -> Vec<Point<Pixels>> {
    let pt = |x: f64, y: f64| {
        point(
            origin.x + px(x as f32 * scale),
            origin.y + px(y as f32 * scale),
        )
    };
    match shape {
        Shape::Rect { x, y, w, h } => {
            vec![pt(*x, *y), pt(x + w, *y), pt(x + w, y + h), pt(*x, y + h)]
        }
        Shape::Ellipse { x, y, w, h } => (0..64)
            .map(|i| {
                let a = i as f64 / 64.0 * std::f64::consts::TAU;
                pt(x + w / 2.0 * (1.0 + a.cos()), y + h / 2.0 * (1.0 + a.sin()))
            })
            .collect(),
        Shape::Polygon { points } => points.iter().map(|q| pt(q.x, q.y)).collect(),
    }
}

fn paint_mask_shape(
    shape: &Shape,
    mask: &MaskNode,
    origin: Point<Pixels>,
    scale: f32,
    p: &Palette,
    window: &mut Window,
) {
    let points = shape_points(shape, origin, scale);
    if points.len() < 3 {
        return;
    }
    let outline = |width: f32, dashed: bool| {
        let mut b = PathBuilder::stroke(px(width));
        if dashed {
            b = b.dash_array(&[px(6.0), px(4.0)]);
        }
        b.add_polygon(&points, true);
        b.build().ok()
    };
    let filled = || {
        let mut b = PathBuilder::fill();
        b.add_polygon(&points, true);
        b.build().ok()
    };
    match mask.state {
        MaskState::Covered | MaskState::Active => {
            if let Some(path) = filled() {
                window.paint_path(path, p.heat2);
            }
            let (width, color) = if mask.state == MaskState::Active {
                (3.0, p.focus)
            } else {
                (1.0, p.ink3)
            };
            if let Some(path) = outline(width, false) {
                window.paint_path(path, color);
            }
        }
        MaskState::Uncovered if mask.active => {
            if let Some(path) = outline(2.0, true) {
                window.paint_path(path, p.focus);
            }
        }
        MaskState::Uncovered => {}
    }
}

// ── Card chrome ──────────────────────────────────────────────────────────

/// `.card`: surface, 1px line border, 14px corners, soft shadow; a bar with
/// the card's name and note type, then the face (`.card__face`).
pub fn chrome(title: impl Into<SharedString>, card: &Card, face: AnyElement, p: &Palette) -> Div {
    let kind = match card.note_type {
        NoteType::PromptResponse => "prompt response",
        NoteType::Cloze => "cloze",
        NoteType::Occlusion => "occlusion",
    };
    chrome_with(
        title,
        ui::badge(kind, Badge::Neutral, p).into_any_element(),
        face,
        false,
        p,
    )
}

/// `.card` with any badge. `top` keeps the face at the top (the study
/// screen: the front stays where it is on the reveal).
pub fn chrome_with(
    title: impl Into<SharedString>,
    badge: AnyElement,
    face: AnyElement,
    top: bool,
    p: &Palette,
) -> Div {
    let mut body = div()
        .flex_1()
        .flex()
        .flex_col()
        .px(px(24.0))
        .pb(px(40.0))
        .child(face);
    body = if top {
        body.pt(px(56.0))
    } else {
        body.justify_center().pt(px(24.0))
    };
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_h(px(360.0))
        .bg(p.surface)
        .border_1()
        .border_color(p.line)
        .rounded(px(14.0))
        .shadow(ui::shadow(p))
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .items_center()
                .gap(px(12.0))
                .px(px(16.0))
                .py(px(12.0))
                .child(ui::legend(title, p))
                .child(badge),
        )
        .child(body)
}
