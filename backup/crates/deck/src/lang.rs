//! BCP 47 language tag checks (well-formedness per RFC 5646).

use inza_html::policy::is_language_tag;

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
    if is_language_tag(tag) {
        return Ok(());
    }
    Err(suggest(tag))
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
    if replaced != tag && is_language_tag(&replaced) {
        return Some(replaced);
    }
    None
}
