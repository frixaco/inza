//! Numbers, durations, and plain text for display.

/// `12,345`.
pub fn number(n: u32) -> String {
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

/// A duration as on the grade buttons: 45s, 10m, 3h, 5d, 3.2mo, 1.4y
/// (apps/web/src/lib/format.ts).
pub fn duration(secs: f64) -> String {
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
pub fn next_interval(s: &inza_core::sched::Schedule) -> String {
    use inza_core::sched::Due;
    if let Due::At { ms } = s.due {
        return duration((ms - now_ms()) as f64 / 1000.0);
    }
    if s.interval_days > 0 {
        return duration(s.interval_days as f64 * 86400.0);
    }
    if s.step_secs > 0 {
        return duration(s.step_secs as f64);
    }
    "—".into()
}

pub fn bytes(n: u64) -> String {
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

/// A core message as a sentence: "not undone: …" → "Not undone: ….".
pub fn sentence(s: &str) -> String {
    let mut c = s.chars();
    let mut out: String = c
        .next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default();
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

/// The undo button for a core undo label: "Answer" → "Undo answer".
pub fn undo_text(label: &str) -> String {
    let mut c = label.chars();
    let rest: String = c
        .next()
        .map(|f| f.to_lowercase().chain(c).collect())
        .unwrap_or_default();
    format!("Undo {rest}")
}

/// `1 card`, `2,000 cards`.
pub fn plural(n: usize, word: &str) -> String {
    format!(
        "{} {word}{}",
        number(n as u32),
        if n == 1 { "" } else { "s" }
    )
}
