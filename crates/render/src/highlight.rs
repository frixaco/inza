//! Code highlighting for `pre > code[data-language]`, with syntect's bundled
//! grammars and the pure-Rust regex engine (works in WASM).
//!
//! The output is a highlight kind per range, not theme colors: each painter
//! maps kinds to colors ([`crate::highlight_color`]), and web to CSS classes.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

use crate::color::ColorName;

/// Code longer than this is shown without highlighting.
const MAX_HIGHLIGHT_BYTES: usize = 32 * 1024;

/// Code whose highlighting work could exceed this is shown without
/// highlighting. The grammars' backtracking regexes are tried at each
/// position of a line, so a line costs about its length squared: a few
/// kilobytes of ordinary code fit, while lines of adversarial text that
/// took seconds each do not.
const MAX_HIGHLIGHT_COST: usize = 128 * 1024;

/// The estimated highlighting work of `code`.
fn highlight_cost(code: &str) -> usize {
    code.split_inclusive('\n')
        .map(|line| (line.len() + 1).saturating_mul(line.len() + 1))
        .fold(0, usize::saturating_add)
}

/// The kind of a highlighted code token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HighlightKind {
    Comment,
    Keyword,
    Operator,
    String,
    Number,
    Constant,
    Function,
    Type,
    Tag,
    Attribute,
}

impl HighlightKind {
    /// The content color that shows this kind.
    pub fn color_name(self) -> Option<ColorName> {
        Some(match self {
            HighlightKind::Comment => ColorName::Gray,
            HighlightKind::Keyword => ColorName::Purple,
            HighlightKind::Operator => return None,
            HighlightKind::String => ColorName::Green,
            HighlightKind::Number | HighlightKind::Constant => ColorName::Orange,
            HighlightKind::Function => ColorName::Blue,
            HighlightKind::Type => ColorName::Yellow,
            HighlightKind::Tag => ColorName::Red,
            HighlightKind::Attribute => ColorName::Orange,
        })
    }
}

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn find_syntax<'a>(set: &'a SyntaxSet, language: &str) -> Option<&'a SyntaxReference> {
    let token = language.to_ascii_lowercase();
    let token = match token.as_str() {
        "js" | "jsx" | "ts" | "tsx" | "typescript" | "mjs" | "node" => "javascript",
        "sh" | "shell" | "zsh" | "console" => "bash",
        "c++" | "cxx" | "hpp" => "cpp",
        "objc" | "objective-c" => "m",
        "golang" => "go",
        "yml" => "yaml",
        "htm" | "xhtml" => "html",
        "c#" | "csharp" => "cs",
        "md" => "markdown",
        "tex" => "latex",
        "plain" | "text" | "txt" | "plaintext" => return None,
        other => other,
    };
    set.find_syntax_by_token(token)
}

/// Whether a language name has a grammar.
pub fn is_highlightable(language: &str) -> bool {
    find_syntax(syntaxes(), language).is_some()
}

/// A highlighted byte range of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HighlightRange {
    pub start: usize,
    pub end: usize,
    pub kind: HighlightKind,
}

/// Highlights `code`. Returns sorted, non-overlapping byte ranges; text
/// outside them is plain. Unknown languages give no ranges.
pub(crate) fn highlight(code: &str, language: &str) -> Vec<HighlightRange> {
    if code.len() > MAX_HIGHLIGHT_BYTES || highlight_cost(code) > MAX_HIGHLIGHT_COST {
        return Vec::new();
    }
    let set = syntaxes();
    let Some(syntax) = find_syntax(set, language) else {
        return Vec::new();
    };
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut ranges: Vec<HighlightRange> = Vec::new();
    let mut offset = 0;
    for line in code.split_inclusive('\n') {
        let owned;
        // The `newlines` grammars expect each line to end with `\n`.
        let parsed = if line.ends_with('\n') {
            line
        } else {
            owned = format!("{line}\n");
            &owned
        };
        let Ok(ops) = state.parse_line(parsed, set) else {
            return Vec::new();
        };
        let mut pos = 0;
        for (at, op) in ops {
            let at = at.min(line.len());
            push_range(&mut ranges, offset + pos, offset + at, &stack);
            pos = at;
            if stack.apply(&op).is_err() {
                return Vec::new();
            }
        }
        push_range(&mut ranges, offset + pos, offset + line.len(), &stack);
        offset += line.len();
    }
    ranges
}

fn push_range(ranges: &mut Vec<HighlightRange>, start: usize, end: usize, stack: &ScopeStack) {
    if start >= end {
        return;
    }
    let Some(kind) = classify(stack.as_slice()) else {
        return;
    };
    if let Some(last) = ranges.last_mut()
        && last.end == start
        && last.kind == kind
    {
        last.end = end;
        return;
    }
    ranges.push(HighlightRange { start, end, kind });
}

/// The innermost scope with a kind decides.
fn classify(scopes: &[Scope]) -> Option<HighlightKind> {
    scopes
        .iter()
        .rev()
        .find_map(|scope| kind_of(&scope.build_string()))
}

fn kind_of(scope: &str) -> Option<HighlightKind> {
    let has = |prefix: &str| {
        scope == prefix
            || scope
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.'))
    };
    Some(if has("comment") {
        HighlightKind::Comment
    } else if has("string") {
        HighlightKind::String
    } else if has("constant.numeric") {
        HighlightKind::Number
    } else if has("constant") {
        HighlightKind::Constant
    } else if has("keyword.operator") {
        HighlightKind::Operator
    } else if has("keyword") || has("storage") || has("variable.language") {
        HighlightKind::Keyword
    } else if has("entity.name.function")
        || has("support.function")
        || has("variable.function")
        || has("support.macro")
        || has("entity.name.macro")
    {
        HighlightKind::Function
    } else if has("entity.name.type")
        || has("entity.name.class")
        || has("entity.name.struct")
        || has("entity.name.enum")
        || has("entity.name.trait")
        || has("entity.name.interface")
        || has("entity.other.inherited-class")
        || has("support.type")
        || has("support.class")
    {
        HighlightKind::Type
    } else if has("entity.name.tag") {
        HighlightKind::Tag
    } else if has("entity.other.attribute-name") {
        HighlightKind::Attribute
    } else {
        return None;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(code: &str, language: &str) -> Vec<(String, HighlightKind)> {
        highlight(code, language)
            .into_iter()
            .map(|r| (code[r.start..r.end].to_string(), r.kind))
            .collect()
    }

    #[test]
    fn rust() {
        let k = kinds("let r1 = &s; // borrow\nfn main() { \"x\"; 42 }", "rust");
        assert!(k.contains(&("let".into(), HighlightKind::Keyword)), "{k:?}");
        assert!(
            k.contains(&("// borrow\n".into(), HighlightKind::Comment)),
            "{k:?}"
        );
        assert!(
            k.contains(&("\"x\"".into(), HighlightKind::String)),
            "{k:?}"
        );
        assert!(k.contains(&("42".into(), HighlightKind::Number)), "{k:?}");
        assert!(
            k.contains(&("main".into(), HighlightKind::Function)),
            "{k:?}"
        );
    }

    #[test]
    fn code_over_the_work_budget_is_plain() {
        // Ordinary code of a few kilobytes is highlighted.
        let ordinary = "fn main() {\n    let v: Vec<u32> = (0..10).map(|x| x * 2).collect();\n}\n";
        let code = ordinary.repeat(24);
        assert!(code.len() > 1500 && highlight_cost(&code) <= MAX_HIGHLIGHT_COST);
        assert!(!highlight(&code, "rust").is_empty());
        // Long lines are not: one line of 400 bytes is within the byte
        // limit but over the work budget.
        let long = "let x = 1; ".repeat(40);
        assert!(highlight_cost(&long) > MAX_HIGHLIGHT_COST);
        assert!(highlight(&long, "rust").is_empty());
        // Lines on which the Makefile grammar backtracks for 50 ms each
        // used to take seconds for one card.
        let slow = format!("{}\n", "&".repeat(128)).repeat(200);
        let start = std::time::Instant::now();
        assert!(highlight(&slow, "makefile").is_empty());
        assert!(start.elapsed() < std::time::Duration::from_millis(100));
    }

    #[test]
    fn aliases_and_unknown() {
        assert!(is_highlightable("Python"));
        assert!(is_highlightable("py"));
        assert!(is_highlightable("ts"));
        assert!(is_highlightable("c++"));
        assert!(!is_highlightable("text"));
        assert!(highlight("x = 1", "no-such-language").is_empty());
        assert!(!kinds("def f(): return 'a'", "python").is_empty());
    }
}
