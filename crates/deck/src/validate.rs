//! Semantic validation of the model (DECK_DESIGN §11 "Validation").
//!
//! Works on the model alone, so notes built in code (the editor, the CLI, MCP)
//! get the same checks as notes read from files.

use std::collections::HashSet;

use crate::decode::{index, join};
use crate::error::ErrorCode;
use crate::geometry;
use crate::html;
use crate::ids::{self, TagError};
use crate::lang;
use crate::model::*;
use crate::package::AssetSet;

/// A semantic problem: a field path, an optional byte offset inside that
/// field's string value, and the message.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Issue {
    pub path: String,
    pub offset: Option<usize>,
    pub code: ErrorCode,
    pub message: String,
    pub fix: Option<String>,
}

/// When a container is visible on a card.
#[derive(Clone, Copy)]
struct Vis {
    front: bool,
    back: bool,
}
const FRONT_BACK: Vis = Vis {
    front: true,
    back: true,
};
const BACK: Vis = Vis {
    front: false,
    back: true,
};
const FRONT: Vis = Vis {
    front: true,
    back: false,
};

pub(crate) struct Ctx<'a> {
    /// Package assets; `None` skips presence and image checks.
    pub assets: Option<AssetSet<'a>>,
    pub issues: Vec<Issue>,
}

impl<'a> Ctx<'a> {
    fn push(
        &mut self,
        path: &str,
        code: ErrorCode,
        message: impl Into<String>,
        fix: Option<String>,
    ) {
        self.issues.push(Issue {
            path: path.to_string(),
            offset: None,
            code,
            message: message.into(),
            fix,
        });
    }

    fn id(&mut self, path: &str, id: &str, what: &str) {
        if let Err(reason) = ids::check_id(id) {
            let fallback = if what == "mask" { "m1" } else { "note-1" };
            let name = path.rsplit('.').next().unwrap_or(path);
            self.push(
                path,
                ErrorCode::IdInvalid,
                format!("{what} ID `{id}` is invalid: {reason}"),
                Some(format!("{name}: {}", ids::suggest_id(id, fallback))),
            );
        }
    }

    fn text(&mut self, path: &str, value: &str) {
        if value.trim().is_empty() {
            let code = if value.is_empty() {
                ErrorCode::FieldEmptyString
            } else {
                ErrorCode::FieldBlankText
            };
            let name = path.rsplit('.').next().unwrap_or(path);
            self.push(
                path,
                code,
                format!("`{name}` needs at least one non-whitespace character."),
                None,
            );
        }
    }

    fn language(&mut self, path: &str, tag: &str) {
        if let Err(s) = lang::check(tag) {
            let name = path.rsplit('.').next().unwrap_or(path);
            self.push(
                path,
                ErrorCode::LanguageInvalid,
                format!("`{tag}` is not a BCP 47 language tag. Use a tag such as `en`, `ja`, or `pt-BR`."),
                s.map(|s| format!("{name}: {s}")),
            );
        }
    }

    /// Asset path rules (§7). Returns true when the path is well-formed.
    fn asset_path(&mut self, path: &str, src: &str) -> bool {
        let name = path.rsplit('.').next().unwrap_or(path);
        let lower = src.to_ascii_lowercase();
        let remote = lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("//");
        let Some(message) = asset_path_problem(src) else {
            return true;
        };
        // The same file under `assets/`: a URL's file name, else the path
        // with `/` separators, without a leading `./` or `/`, an `assets/`
        // in another case, and empty, `.`, and `..` segments.
        let fixed = if remote {
            src.rsplit('/').next().unwrap_or(src).to_string()
        } else {
            src.replace('\\', "/")
        };
        let rest = fixed.trim_start_matches(['.', '/']);
        let rest = match rest.get(..7) {
            Some(p) if p.eq_ignore_ascii_case("assets/") => &rest[7..],
            _ => rest,
        };
        let segs: Vec<&str> = rest
            .split('/')
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .collect();
        let fix =
            (!lower.starts_with("data:")).then(|| format!("{name}: assets/{}", segs.join("/")));
        self.push(path, ErrorCode::AssetPathInvalid, message, fix);
        false
    }

    /// Asset presence: the assets, when the asset is there.
    fn asset(&mut self, path: &str, src: &str) -> Option<AssetSet<'a>> {
        let assets = self.assets?;
        if assets.contains(src) {
            return Some(assets);
        }
        let name = path.rsplit('.').next().unwrap_or(path);
        let near = assets.near(src);
        let (message, fix) = match near {
            Some(k) => (
                format!(
                    "Asset `{src}` is not in the package. Paths are case-sensitive; the package has `{k}`."
                ),
                Some(format!("{name}: {k}")),
            ),
            None => (
                format!("Asset `{src}` is not in the package. Add the file at that path."),
                None,
            ),
        };
        self.push(path, ErrorCode::AssetMissing, message, fix);
        None
    }

    fn media(&mut self, path: &str, m: &Media, vis: Vis, field: &str) {
        let src_path = join(path, "src");
        if self.asset_path(&src_path, &m.src) {
            self.asset(&src_path, &m.src);
        }
        match m.kind {
            MediaKind::Image => {
                match &m.alt {
                    None => self.push(
                        &join(path, "alt"),
                        ErrorCode::MediaAltMissing,
                        "An image needs `alt`: text describing the image.",
                        Some("alt: Describe what the image shows".into()),
                    ),
                    Some(alt) => self.text(&join(path, "alt"), alt),
                }
                if let Some(label) = &m.label {
                    self.push(
                        &join(path, "label"),
                        ErrorCode::MediaLabelOnImage,
                        "`label` is for audio and video. An image is described by `alt`.",
                        Some(format!("alt: {label}")),
                    );
                }
            }
            MediaKind::Audio | MediaKind::Video => {
                if let Some(alt) = &m.alt {
                    self.push(
                        &join(path, "alt"),
                        ErrorCode::MediaAltNotImage,
                        format!(
                            "`alt` is for images. Name {} with `label`.",
                            if m.kind == MediaKind::Audio {
                                "a recording"
                            } else {
                                "a video"
                            }
                        ),
                        Some(format!("label: {alt}")),
                    );
                }
                if let Some(label) = &m.label {
                    self.text(&join(path, "label"), label);
                }
            }
        }
        let never = match m.side {
            Side::Front => !vis.front,
            Side::Back => !vis.back,
            Side::Both => false,
        };
        if never {
            let (shown, fix) = if vis.front {
                ("before the reveal", "side: front")
            } else {
                ("after the reveal", "side: back")
            };
            let fix = if m.side == Side::Front && !vis.front {
                "side: back"
            } else {
                fix
            };
            self.push(
                &join(path, "side"),
                ErrorCode::MediaSideNeverVisible,
                format!(
                    "`side: {}` can never show here: `{field}` is visible only {shown}. Remove `side` or use `{fix}`.",
                    m.side.as_str()
                ),
                Some(fix.to_string()),
            );
        }
    }

    /// Checks a content field. Returns the cloze spans when `cloze_text`.
    fn content(
        &mut self,
        path: &str,
        content: &Content,
        vis: Vis,
        cloze_text: bool,
    ) -> Vec<html::ClozeSpan> {
        let field = path
            .rsplit('.')
            .next()
            .unwrap_or(path)
            .split('[')
            .next()
            .unwrap_or(path)
            .to_string();
        let mut clozes = Vec::new();
        if content.is_empty() {
            self.push(
                path,
                ErrorCode::FieldEmptyList,
                format!("`{field}` needs at least one part."),
                None,
            );
        }
        for (i, part) in content.iter().enumerate() {
            let pp = index(path, i);
            match &part.html {
                Some(h) if h.trim().is_empty() => self.text(&join(&pp, "html"), h),
                Some(h) => {
                    let checked = html::check(h, cloze_text);
                    for issue in checked.issues {
                        self.issues.push(Issue {
                            path: join(&pp, "html"),
                            offset: Some(issue.offset),
                            code: issue.code,
                            message: issue.message,
                            fix: issue.fix,
                        });
                    }
                    clozes.extend(checked.clozes);
                }
                None => {
                    if part.media.is_empty() {
                        let msg = if part.label.is_some() {
                            "A part with only a `label` shows nothing. Add `html`, `media`, or both."
                        } else {
                            "A part needs `html`, a non-empty `media` list, or both."
                        };
                        self.push(
                            &pp,
                            ErrorCode::PartEmpty,
                            msg,
                            Some(format!(
                                "- {}html: …",
                                part.label
                                    .as_ref()
                                    .map_or(String::new(), |l| format!("label: {l}\n  "))
                            )),
                        );
                    }
                }
            }
            if let Some(l) = &part.label {
                self.text(&join(&pp, "label"), l);
            }
            if let Some(l) = &part.language {
                self.language(&join(&pp, "language"), l);
            }
            for (j, m) in part.media.iter().enumerate() {
                self.media(&index(&join(&pp, "media"), j), m, vis, &field);
            }
        }
        clozes
    }

    /// `prompt` and `reverse` must show something before the reveal.
    fn shows_on_front(&mut self, path: &str, content: &Content) {
        if content.is_empty() {
            return;
        }
        let shows = content.iter().any(|p| {
            p.html.as_ref().is_some_and(|h| !h.trim().is_empty())
                || p.media.iter().any(|m| m.side != Side::Back)
        });
        // Without media, the blank `html` has its own problem.
        if !shows && content.iter().any(|p| !p.media.is_empty()) {
            self.push(
                path,
                ErrorCode::ContentNothingOnFront,
                format!("`{path}` shows nothing before the reveal: its only media has `side: back`. Add a part with `html`, or media visible on the front."),
                Some(format!("- html: The {} shown before the reveal", path.rsplit('.').next().unwrap_or(path))),
            );
        }
    }
}

pub(crate) fn validate_manifest(m: &Manifest) -> Vec<Issue> {
    let mut c = Ctx {
        assets: None,
        issues: Vec::new(),
    };
    if m.format_version < FORMAT_VERSION {
        c.push(
            "format_version",
            ErrorCode::FormatVersionUnsupported,
            format!("`format_version` must be {FORMAT_VERSION}."),
            Some(format!("format_version: {FORMAT_VERSION}")),
        );
    } else if m.format_version > FORMAT_VERSION {
        c.push(
            "format_version",
            ErrorCode::FormatVersionUnsupported,
            format!(
                "This deck uses format_version {}, but this version of Inza reads only format_version {FORMAT_VERSION}. Update the app to import it.",
                m.format_version
            ),
            None,
        );
    }
    c.id("id", &m.id, "Deck");
    c.text("title", &m.title);
    if let Some(d) = &m.description {
        c.text("description", d);
    }
    if let Some(l) = &m.license {
        c.text("license", l);
    }
    if let Some(l) = &m.language {
        c.language("language", l);
    }
    c.issues
}

pub(crate) fn validate_note(note: &Note, assets: Option<AssetSet>) -> Vec<Issue> {
    let mut c = Ctx {
        assets,
        issues: Vec::new(),
    };
    c.id("id", &note.id, "Note");
    let mut seen = HashSet::new();
    for (i, tag) in note.tags.iter().enumerate() {
        let p = index("tags", i);
        match ids::tag_problem(tag) {
            Err(TagError::Whitespace(f)) => c.push(
                &p,
                ErrorCode::TagWhitespace,
                format!("Tag `{tag}` contains whitespace. Tags are single words; use `-` or `_` between words."),
                Some(f),
            ),
            Err(TagError::EmptyLevel(f)) => c.push(
                &p,
                ErrorCode::TagEmptyLevel,
                format!("Tag `{tag}` has an empty level. `/` separates levels, as in `jlpt/n5`; no level may be empty."),
                (!f.is_empty()).then_some(f),
            ),
            Ok(()) => {}
        }
        if !seen.insert(tag.as_str()) {
            c.push(
                &p,
                ErrorCode::TagDuplicate,
                format!("Tag `{tag}` appears twice in this note. Keep one."),
                Some(format!("tags: [{}]", {
                    let mut once = std::collections::BTreeSet::new();
                    note.tags
                        .iter()
                        .filter(|t| once.insert(t.as_str()))
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })),
            );
        }
    }
    if let Some(l) = &note.language {
        c.language("language", l);
    }
    for (i, m) in note.media.iter().enumerate() {
        c.media(&index("media", i), m, FRONT_BACK, "media");
    }
    if let Some(p) = &note.personal {
        c.content("personal", p, BACK, false);
    }
    match &note.body {
        NoteBody::PromptResponse(pr) => {
            c.content("prompt", &pr.prompt, FRONT_BACK, false);
            c.shows_on_front("prompt", &pr.prompt);
            c.content("answer", &pr.answer, BACK, false);
            if let Some(h) = &pr.hint {
                c.content("hint", h, FRONT, false);
            }
            if let Some(t) = &pr.typed {
                c.text("typed", t);
            }
            if let Some(r) = &pr.reverse {
                c.content("reverse", r, FRONT_BACK, false);
                c.shows_on_front("reverse", r);
            }
        }
        NoteBody::Cloze(cl) => {
            let clozes = c.content("text", &cl.text, FRONT_BACK, true);
            let has_any = !clozes.is_empty()
                || c.issues.iter().any(|i| {
                    matches!(
                        i.code,
                        ErrorCode::ClozeInvalidId
                            | ErrorCode::ClozeEmptyAnswer
                            | ErrorCode::ClozeNotSpan
                            // Too deep to find its clozes.
                            | ErrorCode::HtmlTooDeep
                    ) && i.path.starts_with("text")
                });
            if !has_any && !cl.text.is_empty() {
                c.push(
                    "text",
                    ErrorCode::ClozeMissing,
                    "A cloze note's `text` needs at least one cloze span. Wrap each hidden answer in <span data-cloze=\"c1\">…</span>.",
                    Some("text: The capital of France is <span data-cloze=\"c1\">Paris</span>.".into()),
                );
            }
            if let Some(e) = &cl.extra {
                c.content("extra", e, BACK, false);
            }
        }
        NoteBody::Occlusion(o) => {
            if let Some(p) = &o.prompt {
                c.content("prompt", p, FRONT_BACK, false);
            }
            if let Some(e) = &o.extra {
                c.content("extra", e, BACK, false);
            }
            c.text("image.alt", &o.image.alt);
            let mut size = None;
            if c.asset_path("image.src", &o.image.src)
                && let Some(assets) = c.asset("image.src", &o.image.src)
            {
                match assets.image(&o.image.src) {
                        None => c.push(
                            "image.src",
                            ErrorCode::OcclusionImageUnusable,
                            format!(
                                "`{}` is not a usable occlusion image. Use a PNG, JPEG, WebP, or GIF, or an SVG with absolute `width` and `height`.",
                                o.image.src
                            ),
                            None,
                        ),
                        Some(info) if info.animated => c.push(
                            "image.src",
                            ErrorCode::OcclusionImageAnimated,
                            format!("`{}` is animated. An occlusion image must be a still image.", o.image.src),
                            None,
                        ),
                        Some(info) => size = Some((f64::from(info.width), f64::from(info.height))),
                    }
            }
            if o.masks.is_empty() {
                c.push(
                    "masks",
                    ErrorCode::FieldEmptyList,
                    "An occlusion note needs at least one mask.",
                    Some("masks:\n  - id: m1\n    answer: The covered name\n    shapes:\n      - {kind: rect, x: 10, y: 10, w: 100, h: 40}".into()),
                );
            }
            let mut mask_ids = HashSet::new();
            for (i, m) in o.masks.iter().enumerate() {
                let mp = index("masks", i);
                c.id(&join(&mp, "id"), &m.id, "mask");
                if !m.id.is_empty() && !mask_ids.insert(m.id.as_str()) {
                    c.push(
                        &join(&mp, "id"),
                        ErrorCode::IdDuplicateMask,
                        format!("Mask ID `{}` is used twice in this note. Each mask needs its own ID; to cover several places with one mask, give it several shapes.", m.id),
                        (2..)
                            .map(|n| format!("{}-{n}", m.id))
                            .find(|c| o.masks.iter().all(|x| x.id != *c))
                            .map(|c| format!("id: {c}")),
                    );
                }
                c.content(&join(&mp, "answer"), &m.answer, BACK, false);
                if m.shapes.is_empty() {
                    c.push(
                        &join(&mp, "shapes"),
                        ErrorCode::FieldEmptyList,
                        "A mask needs at least one shape.",
                        Some("shapes:\n  - {kind: rect, x: 10, y: 10, w: 100, h: 40}".into()),
                    );
                }
                for (j, s) in m.shapes.iter().enumerate() {
                    shape(&mut c, &index(&join(&mp, "shapes"), j), s, size);
                }
            }
        }
    }
    c.issues
}

fn shape(c: &mut Ctx, path: &str, s: &Shape, size: Option<(f64, f64)>) {
    match s {
        Shape::Rect { x, y, w, h } | Shape::Ellipse { x, y, w, h } => {
            let kind = if matches!(s, Shape::Rect { .. }) {
                "rect"
            } else {
                "ellipse"
            };
            if ![x, y, w, h].iter().all(|v| v.is_finite()) {
                c.push(
                    path,
                    ErrorCode::ShapeNotFinite,
                    "Shape coordinates must be finite numbers.",
                    None,
                );
                return;
            }
            let mut ok = true;
            for (name, v) in [("w", w), ("h", h)] {
                if *v <= 0.0 {
                    ok = false;
                    c.push(
                        &join(path, name),
                        ErrorCode::ShapeSize,
                        format!("`{name}` of a {kind} must be greater than zero. `x` and `y` are the top-left corner; `w` and `h` the size."),
                        None,
                    );
                }
            }
            if let (true, Some((iw, ih))) = (ok, size) {
                let overlaps = if kind == "rect" {
                    geometry::rect_overlaps(*x, *y, *w, *h, iw, ih)
                } else {
                    geometry::ellipse_overlaps(*x, *y, *w, *h, iw, ih)
                };
                if !overlaps {
                    c.push(
                        path,
                        ErrorCode::ShapeOutsideImage,
                        format!("This {kind} does not overlap the image ({iw}×{ih} pixels). Coordinates are in the image's natural pixels from the top-left corner."),
                        None,
                    );
                }
            }
        }
        Shape::Polygon { points } => {
            if points.len() < 3 {
                c.push(
                    &join(path, "points"),
                    ErrorCode::ShapePolygonPoints,
                    format!(
                        "A polygon needs at least three points; this one has {}.",
                        points.len()
                    ),
                    None,
                );
                return;
            }
            if !points.iter().flatten().all(|v| v.is_finite()) {
                c.push(
                    path,
                    ErrorCode::ShapeNotFinite,
                    "Polygon points must be finite numbers.",
                    None,
                );
                return;
            }
            match geometry::check_polygon(points) {
                Err(geometry::PolygonError::SelfIntersecting { edge_a, edge_b }) => {
                    let n = points.len();
                    let message = if edge_a == edge_b {
                        format!(
                            "Polygon points {} and {} are the same point. Remove one.",
                            edge_a,
                            (edge_a + 1) % n
                        )
                    } else {
                        format!(
                            "The polygon intersects itself: the edge from point {} to {} touches the edge from point {} to {}. List the points in order around the outline.",
                            edge_a,
                            (edge_a + 1) % n,
                            edge_b,
                            (edge_b + 1) % n
                        )
                    };
                    c.push(
                        &join(path, "points"),
                        ErrorCode::ShapeSelfIntersecting,
                        message,
                        None,
                    );
                    return;
                }
                Err(geometry::PolygonError::NoArea) => {
                    c.push(
                        &join(path, "points"),
                        ErrorCode::ShapeSelfIntersecting,
                        "The polygon's points are all on one line, so it covers no area.",
                        None,
                    );
                    return;
                }
                Ok(()) => {}
            }
            if let Some((iw, ih)) = size
                && !geometry::polygon_overlaps(points, iw, ih)
            {
                c.push(
                        path,
                        ErrorCode::ShapeOutsideImage,
                        format!("This polygon does not overlap the image ({iw}×{ih} pixels). Coordinates are in the image's natural pixels from the top-left corner."),
                        None,
                    );
            }
        }
    }
}

/// What is wrong with an asset path (§7), or `None` for a valid one.
fn asset_path_problem(src: &str) -> Option<&'static str> {
    let lower = src.to_ascii_lowercase();
    Some(
        if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("//")
        {
            "Remote URLs are not allowed. Put the file in the package under `assets/`."
        } else if lower.starts_with("data:") {
            "`data:` URLs are not allowed. Put the file in the package under `assets/`."
        } else if src.contains('\\') {
            "Asset paths use `/`, not `\\`."
        } else if !src.starts_with("assets/") {
            "Asset paths start with `assets/`, relative to the package root."
        } else if src.split('/').any(|s| s == "..") {
            "Asset paths cannot contain `..`."
        } else if src.split('/').skip(1).any(|s| s.is_empty() || s == ".") || src.ends_with('/') {
            "Asset paths cannot contain empty or `.` segments."
        } else {
            return None;
        },
    )
}

/// True for a valid asset path (§7): under `assets/`, with `/`
/// separators and no `..`, empty, or `.` segment.
pub fn is_asset_path(src: &str) -> bool {
    asset_path_problem(src).is_none()
}
