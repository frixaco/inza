//! Operator dictionary: default spacing and properties of `mo`, after the
//! categories of the MathML Core operator dictionary. Written for Inza from
//! the public W3C data; spacing is in 1/18 em.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Form {
    Prefix,
    Infix,
    Postfix,
}

pub(crate) const STRETCHY: u8 = 1;
pub(crate) const SYMMETRIC: u8 = 2;
pub(crate) const LARGEOP: u8 = 4;
pub(crate) const MOVABLELIMITS: u8 = 8;
/// Placed as an accent (same script level, tight) in `mover` / `munder`.
pub(crate) const ACCENT: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub lspace: u8,
    pub rspace: u8,
    pub flags: u8,
}

impl Entry {
    pub(crate) fn has(self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

const fn e(lspace: u8, rspace: u8, flags: u8) -> Entry {
    Entry {
        lspace,
        rspace,
        flags,
    }
}

/// Default for operators not in the dictionary (MathML Core: thick spaces).
const DEFAULT: Entry = e(5, 5, 0);

const FENCE: Entry = e(0, 0, STRETCHY | SYMMETRIC);
const RELATION: Entry = e(5, 5, 0);
const STRETCHY_RELATION: Entry = e(5, 5, STRETCHY);
const BINARY: Entry = e(4, 4, 0);
const PREFIX_UNARY: Entry = e(0, 0, 0);
const POSTFIX_UNARY: Entry = e(0, 0, 0);
const SEPARATOR: Entry = e(0, 3, 0);
const INVISIBLE: Entry = e(0, 0, 0);
const BIG_OP: Entry = e(3, 3, LARGEOP | SYMMETRIC | MOVABLELIMITS);
const INTEGRAL: Entry = e(3, 3, LARGEOP | SYMMETRIC);
const LIMIT_WORD: Entry = e(0, 3, MOVABLELIMITS);
const ACCENT_STRETCHY: Entry = e(0, 0, STRETCHY | ACCENT);
const ACCENT_FIXED: Entry = e(0, 0, ACCENT);

const OPENING: &str = "([{⌈⌊⟨〈⟦⟪⟬⟮⦃⦅⦇⦉⦋⦍⦏⦑⦓⦕⦗⌜⌞❲";
const CLOSING: &str = ")]}⌉⌋⟩〉⟧⟫⟭⟯⦄⦆⦈⦊⦌⦎⦐⦒⦔⦖⦘⌝⌟❳";
const BARS: &str = "|‖¦⦀";
const RELATIONS: &str = "=<>≠≤≥≦≧≨≩≡≢≈≉≊≅≆≇∼≁≃≄≂∝∈∉∊∋∌∍⊂⊃⊄⊅⊆⊇⊈⊉⊊⊋⊏⊐⊑⊒≪≫⋘⋙≺≻≼≽⪯⪰⊀⊁∣∤∥∦⊥⊢⊣⊤⊨⊩⊪⊫⊬⊭≍≐≑≒≓≔≕≖≗≜≝≞≟≲≳≶≷⊲⊳⊴⊵⋈∷∺∻≀⩽⩾⪅⪆⪇⪈⪉⪊⪋⪌≬";
const ARROWS: &str = "←→↔↚↛↮⇐⇒⇔⇍⇏⇎↦↤↩↪↼↽⇀⇁⇋⇌⇄⇆⟵⟶⟷⟸⟹⟺⟼↞↠↢↣↜↝↫↬⤳↑↓↕⇑⇓⇕↗↘↙↖↰↱";
const BINARIES: &str = "+−±∓×÷·⋅∗*∘∙⊕⊖⊗⊘⊙⊚⊛⊝∪∩⊎⊔⊓∧∨∖⋄⋆★⨯⊞⊟⊠⊡†‡⋉⋊⋋⋌⊼⊻⊺∔∸⋒⋓⋎⋏⨿⩀";
const BIG_OPS: &str = "∑∏∐⋀⋁⋂⋃⨀⨁⨂⨃⨄⨅⨆⨉⫿";
const INTEGRALS: &str = "∫∬∭⨌∮∯∰∱∲∳⨋⨍⨎⨏⨐⨑⨒⨓⨔⨕⨖⨗⨘⨙⨚⨛⨜";
const POSTFIXES: &str = "!′″‴⁗'%°‼℃℉♭♮♯";
/// Characters that are accents above or below a base.
const ACCENTS_STRETCHY: &str =
    "^ˆˇ~˜¯‾_←→↔⏞⏟⎴⎵⏜⏝⏠⏡‿⁀\u{20D7}\u{20D6}\u{20E1}\u{302}\u{303}\u{304}\u{305}\u{30C}\u{332}";
const ACCENTS_FIXED: &str = "˘˙¨´`˚¸˝\u{300}\u{301}\u{306}\u{307}\u{308}\u{30A}\u{30B}";
const LIMIT_WORDS: &[&str] = &[
    "lim", "liminf", "limsup", "lim inf", "lim sup", "max", "min", "sup", "inf", "det", "gcd", "Pr",
];

fn single(text: &str) -> Option<char> {
    let mut it = text.chars();
    let c = it.next()?;
    it.next().is_none().then_some(c)
}

/// Looks up an operator in a form, falling back to the other forms in the
/// order MathML Core gives (infix, postfix, prefix).
pub(crate) fn lookup(text: &str, form: Form) -> Entry {
    if let Some(e) = lookup_exact(text, form) {
        return e;
    }
    for f in [Form::Infix, Form::Postfix, Form::Prefix] {
        if let Some(e) = lookup_exact(text, f) {
            return e;
        }
    }
    DEFAULT
}

fn lookup_exact(text: &str, form: Form) -> Option<Entry> {
    if form == Form::Prefix && LIMIT_WORDS.contains(&text) {
        return Some(LIMIT_WORD);
    }
    let c = single(text)?;
    let is = |set: &str| set.contains(c);
    match form {
        Form::Prefix => {
            if is(OPENING) || is(BARS) {
                Some(FENCE)
            } else if is(BIG_OPS) {
                Some(BIG_OP)
            } else if is(INTEGRALS) {
                Some(INTEGRAL)
            } else if "+−-±∓¬∠∡∢∀∃∄∂∇√∛∜⋄".contains(c) {
                Some(match c {
                    '∀' | '∃' | '∄' => e(0, 3, 0),
                    _ => PREFIX_UNARY,
                })
            } else {
                None
            }
        }
        Form::Postfix => {
            if is(CLOSING) || is(BARS) {
                Some(FENCE)
            } else if is(ACCENTS_STRETCHY) {
                Some(ACCENT_STRETCHY)
            } else if is(ACCENTS_FIXED) {
                Some(ACCENT_FIXED)
            } else if is(POSTFIXES) {
                Some(POSTFIX_UNARY)
            } else {
                None
            }
        }
        Form::Infix => {
            if is(BARS) {
                Some(e(5, 5, STRETCHY | SYMMETRIC))
            } else if is(ARROWS) {
                Some(STRETCHY_RELATION)
            } else if is(RELATIONS) {
                Some(RELATION)
            } else if is(BINARIES) {
                Some(BINARY)
            } else if ",;".contains(c) {
                Some(SEPARATOR)
            } else if ":∶".contains(c) {
                Some(e(5, 5, 0))
            } else if "\u{2061}\u{2062}\u{2063}\u{2064}.…⋯⋮⋰⋱".contains(c) {
                Some(INVISIBLE)
            } else if "/\\".contains(c) {
                Some(e(0, 0, 0))
            } else {
                None
            }
        }
    }
}

/// Whether an operator is an accent when it is the script of `mover` or
/// `munder`.
pub(crate) fn is_accent(text: &str) -> bool {
    single(text).is_some_and(|c| ACCENTS_STRETCHY.contains(c) || ACCENTS_FIXED.contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_and_fallback() {
        assert_eq!(lookup("(", Form::Prefix), FENCE);
        assert_eq!(lookup(")", Form::Infix), FENCE);
        assert_eq!(lookup("+", Form::Infix), BINARY);
        assert_eq!(lookup("−", Form::Prefix), PREFIX_UNARY);
        assert!(lookup("∑", Form::Prefix).has(MOVABLELIMITS));
        assert!(lookup("∫", Form::Prefix).has(LARGEOP));
        assert!(!lookup("∫", Form::Prefix).has(MOVABLELIMITS));
        assert!(lookup("^", Form::Postfix).has(ACCENT));
        assert!(lookup("lim", Form::Prefix).has(MOVABLELIMITS));
        assert_eq!(lookup("foo", Form::Infix), DEFAULT);
        assert_eq!(lookup("=", Form::Prefix), RELATION);
    }
}
