//! Identifier and tag rules (DECK_DESIGN §3, §5).

pub use inza_html::policy::check_id;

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

/// Checks one hierarchical tag (§3). Returns a short reason, with the
/// corrected tag when there is one, when invalid.
pub fn check_tag(tag: &str) -> Result<(), String> {
    if tag.is_empty() {
        return Err("a tag cannot be empty.".into());
    }
    match tag_problem(tag) {
        Ok(()) => Ok(()),
        Err(TagError::Whitespace(f)) => {
            Err(format!("tags cannot contain whitespace: write `{f}`."))
        }
        Err(TagError::EmptyLevel(f)) if f.is_empty() => Err("tag levels cannot be empty.".into()),
        Err(TagError::EmptyLevel(f)) => Err(format!("tag levels cannot be empty: write `{f}`.")),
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
    fn suggested_ids() {
        assert_eq!(suggest_id("my note: one", "x"), "my-note-one");
        assert_eq!(suggest_id("{}", "c1"), "c1");
    }

    #[test]
    fn an_empty_tag_is_named_as_empty() {
        assert_eq!(check_tag(""), Err("a tag cannot be empty.".into()));
        assert_eq!(
            check_tag("a//b"),
            Err("tag levels cannot be empty: write `a/b`.".into())
        );
        assert_eq!(check_tag("/"), Err("tag levels cannot be empty.".into()));
        assert_eq!(
            check_tag("jlpt n5"),
            Err("tags cannot contain whitespace: write `jlpt-n5`.".into())
        );
    }
}
