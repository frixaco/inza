//! Text forms that several commands print: due dates, time spans, tables.

use inza_core::CardChanges;
use inza_core::sched::Due;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::output::Ansi;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// `1 card`, `3 cards`.
pub fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// A span of time, compact as on Anki's grade buttons: `10m`, `5h`, `3d`,
/// `2.5mo`, `1.2y`.
pub fn span(ms: i64) -> String {
    let mins = (ms.max(0) as f64 / 60_000.0).round();
    let days = mins / (24.0 * 60.0);
    if mins < 60.0 {
        format!("{}m", mins.max(1.0))
    } else if mins < 24.0 * 60.0 {
        format!("{}h", (mins / 60.0).round())
    } else if days < 30.0 {
        format!("{}d", days.round())
    } else if days < 365.0 {
        format!("{:.1}mo", days / 30.0)
    } else {
        format!("{:.1}y", days / 365.0)
    }
}

/// When a card is due, in words.
pub fn due(d: &Due, today: i32, now: i64) -> String {
    match *d {
        Due::New { position } => format!("new (#{})", position + 1),
        Due::At { ms } if ms <= now => "now".into(),
        Due::At { ms } => format!("in {}", span(ms - now)),
        Due::Day { day } => match day - today {
            0 => "today".into(),
            1 => "tomorrow".into(),
            n if n > 1 => format!("in {n} days"),
            n => format!("{} overdue", count(n.unsigned_abs() as usize, "day")),
        },
    }
}

/// How long ago a Unix millisecond time was.
pub fn ago(ms: i64, now: i64) -> String {
    if now - ms < 60_000 {
        "just now".into()
    } else {
        format!("{} ago", span(now - ms))
    }
}

/// ` 2 new cards. 1 card archived.` after an edit or delete.
pub fn card_changes(c: &CardChanges) -> String {
    let mut parts = Vec::new();
    for (n, what) in [
        (c.new.len(), "new"),
        (c.restored.len(), "restored"),
        (c.archived.len(), "archived"),
        (c.deleted.len(), "deleted"),
    ] {
        if n > 0 {
            parts.push(format!("{} {what}", count(n, "card")));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" {}.", parts.join(", "))
    }
}

/// The SYNC_DESIGN §5.2 name of an event kind.
pub fn event_kind(kind: u16) -> &'static str {
    match kind {
        1 => "review",
        2 => "review_undo",
        3 => "schedule_set",
        4 => "card_remap",
        5 => "review_history_delete",
        10 => "record_create",
        11 => "record_edit",
        12 => "record_delete",
        13 => "record_archive",
        14 => "record_restore",
        15 => "tags_change",
        16 => "conflict_resolve",
        20 => "fsrs_params_set",
        _ => "unknown",
    }
}

/// `s` cut to `width` display columns, with `…` when cut. Control
/// characters are removed, since `s` is often deck content.
pub fn truncate(s: &str, width: usize) -> String {
    let s = &crate::paint::clean(s);
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// Columns aligned by display width, with a dim header. The last column is
/// not padded. Control characters are removed from the cells, since they
/// often hold deck content (titles, tags).
pub fn table(header: &[&str], rows: &[Vec<String>], a: Ansi) -> String {
    let rows: Vec<Vec<String>> = rows
        .iter()
        .map(|r| r.iter().map(|c| crate::paint::clean(c)).collect())
        .collect();
    let mut widths: Vec<usize> = header.iter().map(|h| h.width()).collect();
    for r in &rows {
        for (i, c) in r.iter().enumerate() {
            widths[i] = widths[i].max(c.width());
        }
    }
    let line = |cells: Vec<String>| {
        let n = cells.len();
        cells
            .into_iter()
            .enumerate()
            .map(|(i, c)| {
                if i + 1 == n {
                    c
                } else {
                    let pad = widths[i] - c.width();
                    format!("{c}{}", " ".repeat(pad))
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let mut out = vec![a.dim(&line(header.iter().map(|h| h.to_string()).collect()))];
    out.extend(rows.iter().map(|r| line(r.clone())));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_read_like_grade_buttons() {
        let min = 60_000;
        assert_eq!(span(0), "1m");
        assert_eq!(span(10 * min), "10m");
        assert_eq!(span(90 * min), "2h");
        assert_eq!(span(3 * 24 * 60 * min), "3d");
        assert_eq!(span(45 * 24 * 60 * min), "1.5mo");
        assert_eq!(span(400 * 24 * 60 * min), "1.1y");
    }

    #[test]
    fn due_dates_in_words() {
        assert_eq!(due(&Due::Day { day: 10 }, 10, 0), "today");
        assert_eq!(due(&Due::Day { day: 11 }, 10, 0), "tomorrow");
        assert_eq!(due(&Due::Day { day: 14 }, 10, 0), "in 4 days");
        assert_eq!(due(&Due::Day { day: 9 }, 10, 0), "1 day overdue");
        assert_eq!(due(&Due::New { position: 0 }, 10, 0), "new (#1)");
        assert_eq!(due(&Due::At { ms: 600_000 }, 0, 0), "in 10m");
    }

    #[test]
    fn tables_and_truncation_count_display_columns() {
        assert_eq!(truncate("日本語のテキスト", 7), "日本語…");
        assert_eq!(truncate("short", 7), "short");
        let t = table(
            &["ID", "TITLE"],
            &[
                vec!["me/日本".into(), "x".into()],
                vec!["a".into(), "y".into()],
            ],
            Ansi::default(),
        );
        assert_eq!(t, "ID       TITLE\nme/日本  x\na        y");
    }
}
