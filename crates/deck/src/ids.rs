//! Identifier and tag rules (DECK_DESIGN §3, §5).

/// Checks an ID (§5): non-empty, no whitespace, no control characters, no
/// `:`, `{`, or `}`. Returns a short reason when invalid.
pub fn check_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("an ID cannot be empty.".into());
    }
    if let Some(c) = id
        .chars()
        .find(|c| c.is_whitespace() || c.is_control() || matches!(c, ':' | '{' | '}'))
    {
        let what = if c.is_whitespace() {
            "whitespace".to_string()
        } else if c.is_control() {
            "a control character".to_string()
        } else {
            format!("`{c}`")
        };
        return Err(format!("IDs cannot contain {what}."));
    }
    Ok(())
}

/// A valid ID close to `id` (or `fallback` when nothing is left).
pub(crate) fn suggest_id(id: &str, fallback: &str) -> String {
    let mut out = String::new();
    for c in id.trim().chars() {
        if c.is_whitespace() || c == ':' {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else if !(c.is_control() || c == '{' || c == '}') {
            out.push(c);
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TagError {
    Whitespace(String),
    EmptyLevel(String),
}

/// Checks one hierarchical tag (§3). Returns a short reason when invalid.
pub fn check_tag(tag: &str) -> Result<(), String> {
    match tag_problem(tag) {
        Ok(()) if tag.is_empty() => Err("a tag cannot be empty.".into()),
        Ok(()) => Ok(()),
        Err(TagError::Whitespace(_)) => Err("tags cannot contain whitespace.".into()),
        Err(TagError::EmptyLevel(_)) => Err("tag levels cannot be empty.".into()),
    }
}

/// Checks one hierarchical tag. The error carries a corrected tag.
pub(crate) fn tag_problem(tag: &str) -> Result<(), TagError> {
    if tag.chars().any(char::is_whitespace) {
        let fixed: String = tag.split_whitespace().collect::<Vec<_>>().join("-");
        return Err(TagError::Whitespace(fixed));
    }
    if tag.split('/').any(str::is_empty) {
        let fixed = tag
            .split('/')
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("/");
        return Err(TagError::EmptyLevel(fixed));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert!(check_id("kaishi-0002-私").is_ok());
        assert!(check_id("tofugu/kana").is_ok());
        assert!(check_id("c1").is_ok());
        for bad in [
            "",
            "a b",
            "a:b",
            "a{b",
            "a}b",
            "a\tb",
            "a\u{7}b",
            "a\u{3000}b",
        ] {
            assert!(check_id(bad).is_err(), "{bad:?}");
        }
        assert_eq!(suggest_id("my note: one", "x"), "my-note-one");
        assert_eq!(suggest_id("{}", "c1"), "c1");
    }

    #[test]
    fn tags() {
        assert_eq!(tag_problem("jlpt/n5"), Ok(()));
        assert_eq!(
            tag_problem("jlpt/"),
            Err(TagError::EmptyLevel("jlpt".into()))
        );
        assert_eq!(tag_problem("/n5"), Err(TagError::EmptyLevel("n5".into())));
        assert_eq!(tag_problem("a//b"), Err(TagError::EmptyLevel("a/b".into())));
        assert!(check_tag("").is_err());
        assert_eq!(
            tag_problem("jlpt n5"),
            Err(TagError::Whitespace("jlpt-n5".into()))
        );
    }
}
