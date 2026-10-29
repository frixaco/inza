//! Human-readable output. With `--json`, the JSON is printed instead.

use serde_json::Value;

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// The text of a card side: the card tree's text, `[…]` for hidden
/// clozes, `[image: alt]` for media.
pub fn card(card: &Value) -> String {
    let mut out = String::new();
    for area in ["front", "note_media", "answer", "personal"] {
        if let Some(a) = card.get(area) {
            walk(a, &mut out);
        }
    }
    tidy(&out)
}

fn tidy(out: &str) -> String {
    let mut clean = String::new();
    for line in out.lines() {
        let l = line.trim_end();
        if l.is_empty() && (clean.is_empty() || clean.ends_with("\n\n")) {
            continue;
        }
        clean.push_str(l);
        clean.push('\n');
    }
    clean.trim().to_string()
}

fn walk(v: &Value, out: &mut String) {
    match v {
        Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
        Value::Object(m) => match m.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => out.push_str(s(&m["text"])),
            "line_break" => out.push('\n'),
            "ruby" => {
                walk(&m["base"], out);
                out.push('(');
                walk(&m["annotation"], out);
                out.push(')');
            }
            "math" => out.push_str("[math]"),
            "cloze_hole" => out.push_str(m.get("text").and_then(Value::as_str).unwrap_or("[…]")),
            "input" => out.push_str("[…]"),
            "typed_input" => out.push_str("[type the answer]\n"),
            "typed_results" => {}
            "occlusion" => out.push_str("[image with masks]\n"),
            "content" if m.get("collapsed").and_then(Value::as_bool) == Some(true) => {
                out.push_str("(hint hidden)\n")
            }
            _ if m.contains_key("src") && m.contains_key("kind") => {
                let kind = s(&m["kind"]);
                let name = m
                    .get("alt")
                    .or_else(|| m.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                out.push_str(&format!(
                    "[{kind}{}{name}]\n",
                    if name.is_empty() { "" } else { ": " }
                ));
            }
            _ => {
                if let Some(l) = m.get("label").and_then(Value::as_str) {
                    out.push_str(&format!("{l}: "));
                }
                for k in [
                    "blocks", "inlines", "items", "entries", "caption", "head", "body", "foot",
                    "cells", "parts", "media", "term", "details",
                ] {
                    if let Some(x) = m.get(k) {
                        walk(x, out);
                        if k == "inlines" {
                            out.push('\n');
                        }
                    }
                }
                if m.contains_key("parts") || m.contains_key("cells") {
                    out.push('\n');
                }
            }
        },
        _ => {}
    }
}

/// When a schedule is due, in words.
pub fn due(schedule: &Value) -> String {
    let d = &schedule["due"];
    match s(&d["kind"]) {
        "at" => {
            let ms = d["ms"].as_i64().unwrap_or(0);
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |x| x.as_millis() as i64);
            let mins = ((ms - now).max(0) + 59_999) / 60_000;
            if mins < 60 {
                format!("in {mins} min")
            } else {
                format!("in {} h", mins / 60)
            }
        }
        "day" => match schedule["interval_days"].as_u64() {
            Some(n) if n > 0 => format!("in {n} days"),
            _ => format!("on day {}", d["day"]),
        },
        "new" => "as a new card".into(),
        _ => "?".into(),
    }
}

pub fn stats(v: &Value) -> String {
    let d = &v["due"];
    let mut t = format!(
        "Due today:   {} new · {} learning · {} review\n\
         Cards:       {} total · {} new · {} learning · {} review · {} suspended · {} archived\n\
         Today:       {} reviews in {} min",
        d["new"],
        d["learning"],
        d["review"],
        v["total_cards"],
        v["new_cards"],
        v["learning_cards"],
        v["review_cards"],
        v["suspended_cards"],
        v["archived_cards"],
        v["reviews_today"],
        v["time_today_ms"].as_u64().unwrap_or(0) / 60_000
    );
    if let Some(r) = v["retention"]["retention"].as_f64() {
        t.push_str(&format!("\nRetention:   {:.1}% (30 days)", r * 100.0));
    }
    if let Some(f) = v["forecast"].as_array() {
        let days: Vec<String> = f
            .iter()
            .take(7)
            .map(|x| {
                (x["learning"].as_u64().unwrap_or(0) + x["review"].as_u64().unwrap_or(0))
                    .to_string()
            })
            .collect();
        if !days.is_empty() {
            t.push_str(&format!("\nNext 7 days: {}", days.join(" ")));
        }
    }
    t
}

pub fn decks(v: &Value) -> String {
    let Some(a) = v.as_array().filter(|a| !a.is_empty()) else {
        return "No decks. Create one with `inza deck new DIR` and `inza deck import DIR --yes`."
            .into();
    };
    let mut t = format!(
        "{:<28} {:<28} {:>6} {:>12}\n",
        "ID", "TITLE", "NOTES", "DUE (n/l/r)"
    );
    for d in a {
        let due = format!(
            "{}/{}/{}",
            d["due"]["new"], d["due"]["learning"], d["due"]["review"]
        );
        let arch = if s(&d["status"]) == "archived" {
            " (archived)"
        } else {
            ""
        };
        t.push_str(&format!(
            "{:<28} {:<28} {:>6} {:>12}{arch}\n",
            s(&d["id"]),
            s(&d["title"]),
            d["notes"],
            due
        ));
    }
    t
}

fn first_text(n: &Value) -> String {
    for k in ["prompt", "text", "reverse"] {
        if let Some(p) = n.get(k) {
            let raw = match p {
                Value::String(x) => x.clone(),
                Value::Array(parts) => parts
                    .iter()
                    .filter_map(|x| x["html"].as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => continue,
            };
            let mut out = String::new();
            let mut tag = false;
            for c in raw.chars() {
                match c {
                    '<' => tag = true,
                    '>' => tag = false,
                    c if !tag => out.push(if c == '\n' { ' ' } else { c }),
                    _ => {}
                }
            }
            let out: String = out.split_whitespace().collect::<Vec<_>>().join(" ");
            return if out.chars().count() > 60 {
                format!("{}…", out.chars().take(59).collect::<String>())
            } else {
                out
            };
        }
    }
    if n.get("image").is_some() {
        return format!("[occlusion: {}]", s(&n["image"]["alt"]));
    }
    String::new()
}

pub fn notes(v: &Value) -> String {
    let Some(a) = v.as_array().filter(|a| !a.is_empty()) else {
        return "No notes.".into();
    };
    let mut t = String::new();
    for n in a {
        let tags = n["note"]["tags"]
            .as_array()
            .map(|x| {
                x.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let arch = if s(&n["status"]) == "live" {
            ""
        } else {
            " (archived)"
        };
        t.push_str(&format!(
            "{:<36} {:<16} {}{}{arch}\n",
            s(&n["key"]),
            s(&n["note"]["type"]),
            first_text(&n["note"]),
            if tags.is_empty() {
                String::new()
            } else {
                format!("  [{tags}]")
            }
        ));
    }
    t
}

pub fn card_changes(head: &str, c: &Value) -> String {
    let mut t = head.to_string();
    for k in ["new", "restored", "archived", "deleted"] {
        let n = c[k].as_array().map_or(0, Vec::len);
        if n > 0 {
            t.push_str(&format!(" {n} cards {k}."));
        }
    }
    t
}

pub fn import_preview(p: &Value) -> String {
    let len = |k: &str| p[k].as_array().map_or(0, Vec::len);
    let tgt = &p["target"];
    let mut t = format!(
        "Import {} ({}) → {} deck {}\n  {} added · {} updated · {} unchanged · {} missing from the package · {} deleted by you\n  cards: {} new · {} kept · {} restored · {} archived · {} deleted",
        s(&p["package_id"]),
        s(&p["title"]),
        s(&tgt["mode"]),
        s(&tgt["deck_id"]),
        len("added"),
        len("updated"),
        len("unchanged"),
        len("missing"),
        len("deleted"),
        p["cards"]["new"].as_array().map_or(0, Vec::len),
        p["cards"]["kept"].as_array().map_or(0, Vec::len),
        p["cards"]["restored"].as_array().map_or(0, Vec::len),
        p["cards"]["archived"].as_array().map_or(0, Vec::len),
        p["cards"]["deleted"].as_array().map_or(0, Vec::len),
    );
    if tgt["title_differs"].as_bool() == Some(true) {
        t.push_str("\n  warning: the package title differs from the stored deck's title; the decks may be unrelated");
    }
    for u in p["updated"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(p["learner_created"].as_array().into_iter().flatten())
    {
        for c in u["conflicts"].as_array().into_iter().flatten() {
            t.push_str(&format!(
                "\n  conflict {} {}: yours {} | package {} → keeping {}",
                s(&u["note_id"]),
                s(&c["field"]),
                c["learner"],
                c["package"],
                s(&c["chosen"])
            ));
        }
    }
    for m in p["missing"].as_array().into_iter().flatten() {
        t.push_str(&format!(
            "\n  missing {}: {}",
            s(&m["note_id"]),
            s(&m["choice"])
        ));
    }
    for r in p["renames"].as_array().into_iter().flatten() {
        t.push_str(&format!(
            "\n  possible rename {} → {}{}",
            s(&r["old_note"]),
            s(&r["new_note"]),
            if r["accepted"].as_bool() == Some(true) {
                " (history moves)"
            } else {
                ""
            }
        ));
    }
    t
}

pub fn conflicts(v: &Value) -> String {
    let mut t = String::new();
    for c in v["conflicts"].as_array().into_iter().flatten() {
        t.push_str(&format!(
            "{} {} {} ({}{})\n",
            &s(&c["id"])[..s(&c["id"]).len().min(12)],
            s(&c["record_type"]),
            s(&c["record_id"]),
            s(&c["kind"]),
            if c["open"].as_bool() == Some(false) {
                ", resolved"
            } else {
                ""
            }
        ));
        for f in c["fields"].as_array().into_iter().flatten() {
            t.push_str(&format!(
                "    {}: current {} | proposed {}\n",
                s(&f["name"]),
                f["current"],
                f["proposed"]
            ));
        }
    }
    for r in v["rejected"].as_array().into_iter().flatten() {
        t.push_str(&format!(
            "rejected change (kind {}): {}\n",
            r["kind"],
            s(&r["reason"])
        ));
    }
    if t.is_empty() {
        "No open conflicts.".into()
    } else {
        t
    }
}

pub fn kv(title: &str, v: &Value) -> String {
    fn go(v: &Value, prefix: &str, out: &mut String) {
        match v {
            Value::Object(m) => {
                for (k, x) in m {
                    if x.is_object() {
                        go(x, prefix, out);
                    } else {
                        out.push_str(&format!("{prefix}{k:<28} {x}\n"));
                    }
                }
            }
            x => out.push_str(&format!("{prefix}{x}\n")),
        }
    }
    let mut out = format!("{title}\n");
    go(v, "  ", &mut out);
    out
}
