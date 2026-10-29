//! BCP 47 language tag checks (well-formedness per RFC 5646).

/// Checks a language tag (§4 Language). Returns a short reason when it is
/// not a well-formed BCP 47 tag.
pub fn check_language(tag: &str) -> Result<(), String> {
    match check(tag) {
        Ok(()) => Ok(()),
        Err(Some(s)) if !s.is_empty() => Err(format!(
            "`{tag}` is not a BCP 47 language tag; did you mean `{s}`?"
        )),
        Err(_) => Err(format!("`{tag}` is not a BCP 47 language tag.")),
    }
}

/// `Ok` when `tag` is a well-formed BCP 47 tag, else a suggested
/// replacement (possibly empty).
pub(crate) fn check(tag: &str) -> Result<(), Option<String>> {
    if well_formed(tag) {
        return Ok(());
    }
    Err(suggest(tag))
}

fn alpha(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphabetic())
}
fn digit(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit())
}
fn alnum(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn well_formed(tag: &str) -> bool {
    if tag.is_empty() || !tag.is_ascii() {
        return false;
    }
    let subtags: Vec<&str> = tag.split('-').collect();
    if subtags
        .iter()
        .any(|s| s.is_empty() || s.len() > 8 || !alnum(s))
    {
        return false;
    }
    let mut i = 0;
    let first = subtags[0];
    if first.eq_ignore_ascii_case("x") {
        return subtags.len() > 1;
    }
    // Primary language: 2–3 letters. 4–8 letter subtags are reserved or
    // unregistered, so a tag such as `english` is not a usable language.
    if !(alpha(first) && (2..=3).contains(&first.len())) {
        return false;
    }
    i += 1;
    // extlang
    let mut ext = 0;
    while i < subtags.len() && ext < 3 && subtags[i].len() == 3 && alpha(subtags[i]) {
        i += 1;
        ext += 1;
    }
    // script
    if i < subtags.len() && subtags[i].len() == 4 && alpha(subtags[i]) {
        i += 1;
    }
    // region
    if i < subtags.len()
        && ((subtags[i].len() == 2 && alpha(subtags[i]))
            || (subtags[i].len() == 3 && digit(subtags[i])))
    {
        i += 1;
    }
    // variants
    while i < subtags.len() {
        let s = subtags[i];
        let variant =
            (5..=8).contains(&s.len()) || (s.len() == 4 && s.as_bytes()[0].is_ascii_digit());
        if !variant {
            break;
        }
        i += 1;
    }
    // extensions
    while i < subtags.len() && subtags[i].len() == 1 && !subtags[i].eq_ignore_ascii_case("x") {
        i += 1;
        let start = i;
        while i < subtags.len() && (2..=8).contains(&subtags[i].len()) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    // private use
    if i < subtags.len() && subtags[i].eq_ignore_ascii_case("x") {
        return i + 1 < subtags.len();
    }
    i == subtags.len()
}

const NAMES: &[(&str, &str)] = &[
    ("english", "en"),
    ("japanese", "ja"),
    ("german", "de"),
    ("french", "fr"),
    ("spanish", "es"),
    ("italian", "it"),
    ("portuguese", "pt"),
    ("chinese", "zh"),
    ("korean", "ko"),
    ("russian", "ru"),
    ("arabic", "ar"),
    ("dutch", "nl"),
    ("polish", "pl"),
    ("swedish", "sv"),
    ("turkish", "tr"),
    ("hindi", "hi"),
    ("greek", "el"),
    ("hebrew", "he"),
    ("latin", "la"),
    ("ukrainian", "uk"),
    ("vietnamese", "vi"),
    ("thai", "th"),
    ("czech", "cs"),
    ("finnish", "fi"),
    ("danish", "da"),
    ("norwegian", "no"),
];

fn suggest(tag: &str) -> Option<String> {
    let lower = tag.trim().to_ascii_lowercase();
    if let Some((_, code)) = NAMES.iter().find(|(n, _)| *n == lower) {
        return Some((*code).to_string());
    }
    let replaced = tag.trim().replace('_', "-");
    if replaced != tag && well_formed(&replaced) {
        return Some(replaced);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags() {
        for ok in [
            "en",
            "ja",
            "pt-BR",
            "zh-Hant-TW",
            "es-419",
            "sl-rozaj",
            "de-CH-1901",
            "en-a-bbb-x-ccc",
            "x-klingon",
            "yue",
        ] {
            assert!(check(ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "e", "english", "en_US", "en-", "-en", "ja JP", "日本", "en-x", "en-a",
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
        assert_eq!(check("en_US"), Err(Some("en-US".into())));
        assert_eq!(check("Japanese"), Err(Some("ja".into())));
    }
}
