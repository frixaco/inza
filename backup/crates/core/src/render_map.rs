//! Maps stored notes (deck format types) onto `inza-render` input types.

use inza_deck as deck;
use inza_render as render;

use crate::model::Assets;

fn media(m: &deck::Media, assets: &Assets) -> render::Media {
    let a = assets.get(&m.src);
    render::Media {
        kind: match m.kind {
            deck::MediaKind::Image => render::MediaKind::Image,
            deck::MediaKind::Audio => render::MediaKind::Audio,
            deck::MediaKind::Video => render::MediaKind::Video,
        },
        src: m.src.clone(),
        alt: m.alt.clone(),
        label: m.label.clone(),
        side: match m.side {
            deck::Side::Both => render::MediaSide::Both,
            deck::Side::Front => render::MediaSide::Front,
            deck::Side::Back => render::MediaSide::Back,
        },
        width: a.and_then(|a| a.width),
        height: a.and_then(|a| a.height),
    }
}

fn content(c: &deck::Content, assets: &Assets) -> render::Content {
    render::Content {
        parts: c
            .iter()
            .map(|p| render::Part {
                label: p.label.clone(),
                html: p.html.clone(),
                language: p.language.clone(),
                media: p.media.iter().map(|m| media(m, assets)).collect(),
            })
            .collect(),
    }
}

fn shape(s: &deck::Shape) -> render::Shape {
    match s {
        deck::Shape::Rect { x, y, w, h } => render::Shape::Rect {
            x: *x,
            y: *y,
            w: *w,
            h: *h,
        },
        deck::Shape::Ellipse { x, y, w, h } => render::Shape::Ellipse {
            x: *x,
            y: *y,
            w: *w,
            h: *h,
        },
        deck::Shape::Polygon { points } => render::Shape::Polygon {
            points: points
                .iter()
                .map(|[x, y]| render::Point { x: *x, y: *y })
                .collect(),
        },
    }
}

/// The render input of a note. `deck_language` is inherited when the note
/// has no language (DECK §4 Language).
pub fn render_note(n: &deck::Note, assets: &Assets, deck_language: Option<&str>) -> render::Note {
    let c = |x: &deck::Content| content(x, assets);
    let body = match &n.body {
        deck::NoteBody::PromptResponse(p) => {
            render::NoteBody::PromptResponse(render::PromptResponse {
                prompt: c(&p.prompt),
                answer: c(&p.answer),
                hint: p.hint.as_ref().map(c),
                typed: p.typed.clone(),
                reverse: p.reverse.as_ref().map(c),
            })
        }
        deck::NoteBody::Cloze(z) => render::NoteBody::Cloze(render::Cloze {
            text: c(&z.text),
            extra: z.extra.as_ref().map(c),
            typed: z.typed,
        }),
        deck::NoteBody::Occlusion(o) => {
            let a = assets.get(&o.image.src);
            render::NoteBody::Occlusion(render::Occlusion {
                prompt: o.prompt.as_ref().map(c),
                image: render::OcclusionImage {
                    src: o.image.src.clone(),
                    alt: o.image.alt.clone(),
                    width: a.and_then(|a| a.width).unwrap_or(0),
                    height: a.and_then(|a| a.height).unwrap_or(0),
                },
                masks: o
                    .masks
                    .iter()
                    .map(|m| render::Mask {
                        id: m.id.clone(),
                        answer: c(&m.answer),
                        shapes: m.shapes.iter().map(shape).collect(),
                    })
                    .collect(),
                hide: match o.hide {
                    deck::Hide::All => render::Hide::All,
                    deck::Hide::One => render::Hide::One,
                },
                extra: o.extra.as_ref().map(c),
            })
        }
    };
    render::Note {
        language: n
            .language
            .clone()
            .or_else(|| deck_language.map(str::to_string)),
        media: n.media.iter().map(|m| media(m, assets)).collect(),
        personal: n.personal.as_ref().map(c),
        body,
    }
}

/// The plain text of HTML (tags removed, common entities decoded), for
/// search and sort fields. Inline elements (`b`, `mark`, `sub`, cloze
/// spans, ...) do not split a word; block elements, line breaks, table
/// cells, and ruby text do.
pub fn plain_text(html: &str) -> String {
    const BREAKS: &[&str] = &[
        "p",
        "br",
        "hr",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "div",
        "blockquote",
        "pre",
        "ul",
        "ol",
        "li",
        "dl",
        "dt",
        "dd",
        "table",
        "caption",
        "thead",
        "tbody",
        "tfoot",
        "tr",
        "th",
        "td",
        "rt",
        "rp",
        "math",
        "mtable",
        "mtr",
        "mtd",
    ];
    let mut out = String::with_capacity(html.len());
    let mut tag: Option<String> = None;
    for ch in html.chars() {
        match (&mut tag, ch) {
            (None, '<') => tag = Some(String::new()),
            (Some(t), '>') => {
                let name: String = t
                    .trim_start_matches('/')
                    .chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect::<String>()
                    .to_ascii_lowercase();
                if BREAKS.contains(&name.as_str()) {
                    out.push(' ');
                }
                tag = None;
            }
            (Some(t), c) => t.push(c),
            (None, c) => out.push(c),
        }
    }
    let out = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Every piece of text of a note, for search.
pub fn note_text(n: &deck::Note) -> String {
    let mut out = Vec::new();
    let mut c = |x: &deck::Content| {
        for p in x {
            if let Some(h) = &p.html {
                out.push(plain_text(h));
            }
            if let Some(l) = &p.label {
                out.push(l.clone());
            }
        }
    };
    match &n.body {
        deck::NoteBody::PromptResponse(p) => {
            c(&p.prompt);
            c(&p.answer);
            if let Some(x) = &p.hint {
                c(x);
            }
            if let Some(x) = &p.reverse {
                c(x);
            }
        }
        deck::NoteBody::Cloze(z) => {
            c(&z.text);
            if let Some(x) = &z.extra {
                c(x);
            }
        }
        deck::NoteBody::Occlusion(o) => {
            if let Some(x) = &o.prompt {
                c(x);
            }
            for m in &o.masks {
                c(&m.answer);
            }
            if let Some(x) = &o.extra {
                c(x);
            }
        }
    }
    if let Some(p) = &n.personal {
        c(p);
    }
    out.join(" ")
}

/// The first text of a note (the sort field of the browser).
pub fn sort_field(n: &deck::Note) -> String {
    let first = match &n.body {
        deck::NoteBody::PromptResponse(p) => Some(&p.prompt),
        deck::NoteBody::Cloze(z) => Some(&z.text),
        deck::NoteBody::Occlusion(o) => o.prompt.as_ref(),
    };
    first
        .and_then(|c| c.iter().find_map(|p| p.html.as_deref()))
        .map(plain_text)
        .unwrap_or_else(|| match &n.body {
            deck::NoteBody::Occlusion(o) => o.image.alt.clone(),
            _ => String::new(),
        })
}
