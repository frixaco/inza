//! Text forms that several commands print: counts, due dates, time spans,
//! names, and tables.

use inza_core::sched::{Due, Grade, Phase};
use inza_core::{CardChanges, RecordStatus};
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

/// The line under one page of a list: `3 cards`, or the rows shown, the
/// total, and how to see the rest.
pub fn page_footer(offset: u32, shown: usize, total: usize, noun: &str) -> String {
    let offset = offset as usize;
    if offset == 0 && shown == total {
        return count(total, noun);
    }
    if shown == 0 {
        return format!(
            "No {noun}s from --offset {offset} ({} in all).",
            count(total, noun)
        );
    }
    let end = offset + shown;
    let rows = if shown == 1 {
        end.to_string()
    } else {
        format!("{}–{end}", offset + 1)
    };
    let mut t = format!("{rows} of {}.", count(total, noun));
    if end < total {
        t.push_str(&format!(
            " {} more: --offset {end}, or --limit 0 for all.",
            total - end
        ));
    }
    t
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

/// A JSON value in a few words, for a conflict or a preview: text in
/// quotes, a missing value as `(none)`.
pub fn short_value(v: &serde_json::Value, width: usize) -> String {
    let s = match v {
        serde_json::Value::String(s) => format!("\"{s}\""),
        serde_json::Value::Null => "(none)".into(),
        other => other.to_string(),
    };
    truncate(&s, width)
}

pub fn grade_name(g: Grade) -> &'static str {
    match g {
        Grade::Again => "Again",
        Grade::Hard => "Hard",
        Grade::Good => "Good",
        Grade::Easy => "Easy",
    }
}

pub fn phase_name(p: Phase) -> &'static str {
    match p {
        Phase::New => "new",
        Phase::Learning => "learning",
        Phase::Review => "review",
        Phase::Relearning => "relearning",
    }
}

pub fn status_name(s: RecordStatus) -> &'static str {
    match s {
        RecordStatus::Live => "live",
        RecordStatus::Archived => "archived",
        RecordStatus::Deleted => "deleted",
    }
}

/// `s` as one line for a list or table: line breaks and tabs become
/// spaces, and control characters and bidirectional overrides are removed,
/// since `s` is often deck content (an override would reorder the rest of
/// the line on the terminal).
pub fn one_line(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\n' | '\t' | '\r' => Some(' '),
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// `s` without control characters (but line breaks and tabs) and
/// bidirectional overrides, for text that deck content or a server wrote:
/// a terminal must not run the escape sequences in it (colors, the title,
/// the clipboard).
pub fn printable(s: &str) -> String {
    s.chars()
        .filter(|&c| match c {
            '\n' | '\t' => true,
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => false,
            c => !c.is_control(),
        })
        .collect()
}

/// `s` cut to `width` display columns, with `…` when cut, on one line
/// ([`one_line`]).
pub fn truncate(s: &str, width: usize) -> String {
    let s = &one_line(s);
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
/// not padded. Each cell is one line ([`one_line`]), since cells often hold
/// deck content (titles, tags).
pub fn table(header: &[&str], rows: &[Vec<String>], a: Ansi) -> String {
    // Each cell once: made one line and measured.
    let rows: Vec<Vec<(String, usize)>> = rows
        .iter()
        .map(|r| {
            r.iter()
                .map(|c| {
                    let c = one_line(c);
                    let w = c.width();
                    (c, w)
                })
                .collect()
        })
        .collect();
    let mut widths: Vec<usize> = header.iter().map(|h| h.width()).collect();
    for r in &rows {
        for (i, (_, w)) in r.iter().enumerate() {
            widths[i] = widths[i].max(*w);
        }
    }
    // One line, cells padded but the last, without trailing whitespace.
    let line = |out: &mut String, cells: &mut dyn Iterator<Item = (&str, usize)>| {
        let start = out.len();
        let mut cells = cells.enumerate().peekable();
        while let Some((i, (c, w))) = cells.next() {
            out.push_str(c);
            if cells.peek().is_some() {
                out.extend(std::iter::repeat_n(' ', widths[i] - w + 2));
            }
        }
        let end = start + out[start..].trim_end().len();
        out.truncate(end);
    };
    let mut head = String::new();
    line(&mut head, &mut header.iter().map(|h| (*h, h.width())));
    let mut out = a.dim(&head);
    out.reserve(
        rows.iter()
            .map(|r| r.iter().map(|(c, _)| c.len() + 2).sum::<usize>() + 1)
            .sum(),
    );
    for r in &rows {
        out.push('\n');
        line(&mut out, &mut r.iter().map(|(c, w)| (c.as_str(), *w)));
    }
    out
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
    fn page_footers_say_how_to_see_the_rest() {
        assert_eq!(page_footer(0, 3, 3, "card"), "3 cards");
        assert_eq!(
            page_footer(0, 100, 250, "card"),
            "1–100 of 250 cards. 150 more: --offset 100, or --limit 0 for all."
        );
        assert_eq!(page_footer(200, 50, 250, "card"), "201–250 of 250 cards.");
        assert_eq!(page_footer(249, 1, 250, "card"), "250 of 250 cards.");
        assert_eq!(
            page_footer(300, 0, 250, "card"),
            "No cards from --offset 300 (250 cards in all)."
        );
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

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    /// Text as deck content can hold it: any script, wide and combining
    /// characters, controls, and bidirectional overrides.
    fn content() -> impl Strategy<Value = String> {
        proptest::collection::vec(
            prop_oneof![
                any::<char>(),
                Just('\n'),
                Just('\t'),
                Just('\u{1b}'),
                Just('\u{202e}'),
                Just('\u{2067}'),
                Just('\u{301}'),
                Just('日'),
                Just('👩'),
                Just('\u{200d}'),
            ],
            0..40,
        )
        .prop_map(|v| v.into_iter().collect())
    }

    fn single_line(s: &str) -> bool {
        !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    }

    proptest! {
        #[test]
        fn truncate_fits_the_width_on_one_line(s in content(), width in 1usize..30) {
            let t = truncate(&s, width);
            prop_assert!(t.width() <= width, "{t:?} is wider than {width}");
            prop_assert!(single_line(&t), "{t:?}");
        }

        #[test]
        fn table_rows_stay_rows_and_columns_line_up(
            cells in proptest::collection::vec((content(), content()), 1..6)
        ) {
            let rows: Vec<Vec<String>> = cells
                .iter()
                .map(|(a, b)| vec![a.clone(), b.clone(), "end".into()])
                .collect();
            let t = table(&["A", "B", "C"], &rows, Ansi::default());
            let lines: Vec<&str> = t.split('\n').collect();
            prop_assert_eq!(lines.len(), rows.len() + 1, "{}", t);
            // The last column starts at the same display column on every
            // line.
            let col = |l: &str| l.rfind("end").or_else(|| l.rfind('C')).map(|i| l[..i].width());
            let first = col(lines[0]);
            for l in &lines[1..] {
                prop_assert!(single_line(l), "{l:?}");
                prop_assert_eq!(col(l), first, "{}", t);
            }
        }
    }
}
