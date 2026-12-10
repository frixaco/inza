//! inza-html: the safe HTML of the Open Deck format (DECK_DESIGN §6).
//!
//! One allowlist and one set of value rules ([`policy`]) serve the deck
//! validator, which reports what breaks them, and the renderer, which
//! drops it. [`parse`] reads a fragment with html5ever, the parser of a
//! browser, so the tree the validator accepts is the tree that every
//! client draws.

pub mod policy;
mod sanitize;
mod tree;

pub use policy::{
    ColorName, Dir, HTML_ELEMENTS, ListType, MATHML_ELEMENTS, MATHVARIANTS, MAX_DEPTH, Scope,
};
pub use sanitize::{Parsed, parse, parse_checked};
pub use tree::{Attrs, Element, Node, cloze_ids, element_html, to_html};
