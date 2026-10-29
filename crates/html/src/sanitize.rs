//! The sanitizer: parses a fragment with html5ever, the HTML parser of a
//! browser, and keeps only the allowlist.

use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, ExpandedName, ParseOpts, QualName, local_name, ns, parse_fragment};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use crate::policy::{self, Dir, ListType, MATHVARIANTS, MAX_DEPTH, Scope};
use crate::tree::{Element, Node};

/// Elements whose content goes with them. Other elements outside the
/// allowlist are removed and keep their content.
const DROP_CONTENT: &[&str] = &[
    "script",
    "style",
    "template",
    "iframe",
    "frame",
    "frameset",
    "object",
    "embed",
    "noscript",
    "noembed",
    "noframes",
    "textarea",
    "select",
    "option",
    "optgroup",
    "datalist",
    "title",
    "head",
    "xmp",
    "plaintext",
    "img",
    "image",
    "audio",
    "video",
    "picture",
    "source",
    "track",
    "canvas",
    "map",
    "applet",
    "param",
    "input",
    "button",
    "link",
    "meta",
    "base",
    "dialog",
    // MathML.
    "annotation",
    "annotation-xml",
    "mglyph",
    "malignmark",
];

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";

/// A fragment parsed by [`parse_checked`].
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// The sanitized tree, as [`parse`] returns it.
    pub nodes: Vec<Node>,
    /// The parser recovered from an error, so a browser builds a tree that
    /// differs from the markup as written: misnested elements, a block
    /// element inside `p` and an inline element, a table part outside
    /// `table`, or an unclosed tag.
    pub parse_error: bool,
    /// Content nested deeper than [`MAX_DEPTH`] was dropped.
    pub too_deep: bool,
}

/// Parses an HTML fragment as a browser does and keeps only the allowlist.
///
/// - `data-cloze` is kept only with `cloze` (the `text` of a cloze note),
///   only on `span`, and never inside another cloze.
/// - Inside `math`, only MathML elements and text are kept: an HTML
///   element there goes with its content.
/// - Content nested deeper than [`MAX_DEPTH`] goes too.
/// - SVG goes with its content.
pub fn parse(html: &str, cloze: bool) -> Vec<Node> {
    parse_checked(html, cloze).nodes
}

/// [`parse`], and whether the tree differs from the markup as written.
pub fn parse_checked(html: &str, cloze: bool) -> Parsed {
    let (mut parsed, removed) = parse_once(html, cloze);
    // Web parses the serialized tree, which must give the same tree. It
    // may not when the parser recovered from an error (`<a>` in `<a>`
    // after misnested tags) or when an element went: in `<h5>a<x><h6>b`
    // the `h6` is inside `h5`, but in `<h5>a<h6>b` it closes the `h5`. So
    // sanitize the serialized tree again until it stays the same.
    let mut again = parsed.parse_error || removed;
    for _ in 0..MAX_PASSES {
        if !again {
            break;
        }
        let (next, removed) = parse_once(&crate::to_html(&parsed.nodes), cloze);
        again = next.nodes != parsed.nodes && (removed || next.parse_error);
        parsed.nodes = next.nodes;
        parsed.too_deep |= next.too_deep;
    }
    parsed
}

/// Passes of [`parse_checked`] after the first; the tree is stable after
/// one or two.
const MAX_PASSES: usize = 8;

/// One pass of the parser and the sanitizer, and whether it removed an
/// element.
fn parse_once(html: &str, cloze: bool) -> (Parsed, bool) {
    let deepest = Rc::new(Cell::new(0));
    let sink = DepthSink {
        dom: RcDom::default(),
        deepest: deepest.clone(),
    };
    let mut parser = parse_fragment(
        sink,
        ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("body")),
        Vec::new(),
        false,
    );
    // The parser takes time quadratic in the nesting depth. Content nested
    // deeper than MAX_DEPTH goes anyway, so stop reading once the tree is
    // far deeper than that.
    let mut rest = html;
    let mut cut = false;
    while !rest.is_empty() {
        if deepest.get() > PARSE_DEPTH {
            cut = true;
            break;
        }
        let mut end = rest.len().min(PARSE_CHUNK);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        parser.process(StrTendril::from_slice(&rest[..end]));
        rest = &rest[end..];
    }
    let dom = parser.finish();
    let mut s = Sanitizer {
        cloze,
        in_cloze: false,
        in_math: false,
        too_deep: false,
        removed: false,
    };
    let mut nodes = Vec::new();
    // A fragment parses into a synthetic `html` element.
    if let Some(root) = dom.document.children.borrow().first() {
        s.children(root, 0, &mut nodes);
    }
    let parsed = Parsed {
        nodes,
        parse_error: !dom.errors.borrow().is_empty(),
        too_deep: s.too_deep || cut,
    };
    (parsed, s.removed || cut)
}

/// The parser stops reading input once an element is nested this deep.
const PARSE_DEPTH: usize = 4 * MAX_DEPTH;
/// Bytes the parser reads between depth checks.
const PARSE_CHUNK: usize = 1024;

/// An [`RcDom`] that records how deep the deepest inserted element is.
struct DepthSink {
    dom: RcDom,
    deepest: Rc<Cell<usize>>,
}

impl DepthSink {
    /// Records a node inserted as a child of `parent`.
    fn inserted(&self, parent: &Handle) {
        // Counting stops past the limit, which bounds the work per node.
        let mut depth = 1;
        let mut node = parent.clone();
        while depth <= PARSE_DEPTH
            && let Some(up) = Self::parent_of(&node)
        {
            node = up;
            depth += 1;
        }
        self.deepest.set(self.deepest.get().max(depth));
    }

    fn parent_of(node: &Handle) -> Option<Handle> {
        let weak = node.parent.take();
        node.parent.set(weak.clone());
        weak.and_then(|w| w.upgrade())
    }
}

impl TreeSink for DepthSink {
    type Handle = Handle;
    type Output = RcDom;
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) -> RcDom {
        self.dom
    }
    fn parse_error(&self, msg: Cow<'static, str>) {
        self.dom.parse_error(msg);
    }
    fn get_document(&self) -> Handle {
        self.dom.get_document()
    }
    fn elem_name<'a>(&'a self, target: &'a Handle) -> ExpandedName<'a> {
        self.dom.elem_name(target)
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Handle {
        self.dom.create_element(name, attrs, flags)
    }
    fn create_comment(&self, text: StrTendril) -> Handle {
        self.dom.create_comment(text)
    }
    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Handle {
        self.dom.create_pi(target, data)
    }
    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        self.inserted(parent);
        self.dom.append(parent, child);
    }
    fn append_based_on_parent_node(
        &self,
        element: &Handle,
        prev_element: &Handle,
        child: NodeOrText<Handle>,
    ) {
        match Self::parent_of(element) {
            Some(parent) => self.inserted(&parent),
            None => self.inserted(prev_element),
        }
        self.dom
            .append_based_on_parent_node(element, prev_element, child);
    }
    fn append_doctype_to_document(&self, name: StrTendril, public: StrTendril, system: StrTendril) {
        self.dom.append_doctype_to_document(name, public, system);
    }
    fn get_template_contents(&self, target: &Handle) -> Handle {
        self.dom.get_template_contents(target)
    }
    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        self.dom.same_node(x, y)
    }
    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.dom.set_quirks_mode(mode);
    }
    fn append_before_sibling(&self, sibling: &Handle, new_node: NodeOrText<Handle>) {
        if let Some(parent) = Self::parent_of(sibling) {
            self.inserted(&parent);
        }
        self.dom.append_before_sibling(sibling, new_node);
    }
    fn add_attrs_if_missing(&self, target: &Handle, attrs: Vec<Attribute>) {
        self.dom.add_attrs_if_missing(target, attrs);
    }
    fn remove_from_parent(&self, target: &Handle) {
        self.dom.remove_from_parent(target);
    }
    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        self.inserted(new_parent);
        self.dom.reparent_children(node, new_parent);
    }
    fn is_mathml_annotation_xml_integration_point(&self, handle: &Handle) -> bool {
        self.dom.is_mathml_annotation_xml_integration_point(handle)
    }
    fn maybe_clone_an_option_into_selectedcontent(&self, option: &Handle) {
        self.dom.maybe_clone_an_option_into_selectedcontent(option);
    }
}

struct Sanitizer {
    cloze: bool,
    in_cloze: bool,
    in_math: bool,
    too_deep: bool,
    removed: bool,
}

impl Sanitizer {
    fn children(&mut self, node: &Handle, depth: usize, out: &mut Vec<Node>) {
        for child in node.children.borrow().iter() {
            self.node(child, depth, out);
        }
    }

    fn node(&mut self, node: &Handle, depth: usize, out: &mut Vec<Node>) {
        let NodeData::Element { name, attrs, .. } = &node.data else {
            if let NodeData::Text { contents } = &node.data {
                push_text(out, &contents.borrow());
            }
            // Comments, doctypes, processing instructions.
            return;
        };
        let local: &str = &name.local;
        let allowed = match &*name.ns {
            HTML_NS if !self.in_math => policy::html_element(local),
            MATHML_NS if self.in_math || local == "math" => policy::mathml_element(local),
            // HTML inside math, SVG, and anything else.
            _ => {
                self.removed = true;
                return;
            }
        };
        if DROP_CONTENT.contains(&local) {
            self.removed = true;
            return;
        }
        if depth >= MAX_DEPTH {
            self.too_deep = true;
            self.removed = true;
            return;
        }
        // An element outside the allowlist counts towards the depth too,
        // which bounds the recursion here.
        let Some(tag) = allowed else {
            self.removed = true;
            self.children(node, depth + 1, out);
            return;
        };
        let math = tag == "math" || self.in_math;
        let mut el = Element {
            name: tag,
            math,
            attrs: Box::default(),
            children: Vec::new(),
        };
        for attr in attrs.borrow().iter() {
            if attr.name.ns.is_empty() {
                self.attribute(&mut el, &attr.name.local, &attr.value);
            }
        }
        let (was_cloze, was_math) = (self.in_cloze, self.in_math);
        self.in_cloze |= el.attrs.cloze.is_some();
        self.in_math = math;
        self.children(node, depth + 1, &mut el.children);
        (self.in_cloze, self.in_math) = (was_cloze, was_math);
        out.push(Node::Element(el));
    }

    /// Sets the attribute when it is allowed on the element with this value.
    /// Values are trimmed, except `data-cloze`: an ID cannot contain
    /// whitespace (§5), so `" c1"` is not the ID `c1`, as the validator says.
    fn attribute(&self, el: &mut Element, name: &str, raw: &str) {
        let value = raw.trim();
        let a = &mut el.attrs;
        let html = !el.math;
        match (name, el.name) {
            ("lang", _) if policy::is_language_tag(value) => a.lang = Some(value.into()),
            ("dir", _) => a.dir = Dir::parse(value),
            ("title", _) => a.title = Some(value.into()),
            ("href", "a") if html && policy::is_link(value) => a.href = Some(value.into()),
            ("start", "ol") if html => a.start = policy::integer(value),
            ("reversed", "ol") if html => a.reversed = true,
            ("type", "ol") if html => a.list_type = ListType::parse(value),
            ("value", "li") if html => a.value = policy::integer(value),
            ("colspan", "th" | "td") if html => {
                a.colspan = policy::integer(value)
                    .filter(|n| policy::COLSPAN.contains(n))
                    .map(|n| n as u32);
            }
            ("rowspan", "th" | "td") if html => {
                a.rowspan = policy::integer(value)
                    .filter(|n| policy::ROWSPAN.contains(n))
                    .map(|n| n as u32);
            }
            ("scope", "th" | "td") if html => a.scope = Scope::parse(value),
            ("data-language", "code") if html && policy::is_code_language(value) => {
                a.code_language = Some(value.into());
            }
            ("display", "math") => a.display_block = value == "block",
            ("mathvariant", _) if el.math => {
                a.mathvariant = MATHVARIANTS.iter().copied().find(|v| *v == value);
            }
            ("data-cloze", "span")
                if html && self.cloze && !self.in_cloze && policy::check_id(raw).is_ok() =>
            {
                a.cloze = Some(raw.into());
            }
            ("style", "span" | "mark") if html => {
                (a.color, a.background) = policy::style_colors(value);
            }
            _ => {}
        }
    }
}

fn push_text(out: &mut Vec<Node>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(Node::Text(last)) = out.last_mut() {
        last.push_str(text);
    } else {
        out.push(Node::Text(text.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::parse;
    use crate::tree::{cloze_ids, to_html};

    fn clean(html: &str) -> String {
        to_html(&parse(html, false))
    }

    #[test]
    fn keeps_allowed_markup() {
        assert_eq!(
            clean("<p>a <strong>b</strong> <em lang=\"ja\">c</em></p>"),
            "<p>a <strong>b</strong> <em lang=\"ja\">c</em></p>"
        );
        assert_eq!(
            clean("plain &amp; &lt;text&gt;"),
            "plain &amp; &lt;text&gt;"
        );
        assert_eq!(clean("a<br>b<hr>"), "a<br>b<hr>");
    }

    #[test]
    fn drops_scripts_and_handlers() {
        assert_eq!(clean("<script>alert(1)</script>x"), "x");
        assert_eq!(
            clean("<p onclick=\"x()\" class=\"c\" id=\"i\">y</p>"),
            "<p>y</p>"
        );
        assert_eq!(clean("<img src=x onerror=alert(1)>z"), "z");
        assert_eq!(clean("<style>p{}</style><iframe src=x>t</iframe>k"), "k");
        assert_eq!(
            clean("<svg><script>alert(1)</script><text>s</text></svg>v"),
            "v"
        );
        assert_eq!(clean("<!-- c --><font color=red>f</font>"), "f");
        assert_eq!(clean("<template><b>t</b></template>u"), "u");
        assert_eq!(clean("<noscript><b>n</b></noscript>w"), "w");
    }

    #[test]
    fn links() {
        assert_eq!(
            clean("<a href=\"https://example.com/a?b=1&amp;c\">l</a>"),
            "<a href=\"https://example.com/a?b=1&amp;c\">l</a>"
        );
        assert_eq!(clean("<a href=\"javascript:alert(1)\">l</a>"), "<a>l</a>");
        assert_eq!(clean("<a href=\" JaVaScRiPt:x\">l</a>"), "<a>l</a>");
        assert_eq!(
            clean("<a href=\"mailto:a@b.c\">m</a>"),
            "<a href=\"mailto:a@b.c\">m</a>"
        );
        // `href` is allowed only on `a`.
        assert_eq!(
            clean("<span href=\"https://a.b\">s</span>"),
            "<span>s</span>"
        );
    }

    #[test]
    fn full_documents_become_fragments() {
        assert_eq!(
            clean("<!DOCTYPE html><html><head><title>t</title></head><body><p>b</p></body></html>"),
            "<p>b</p>"
        );
    }

    #[test]
    fn invalid_values_go() {
        assert_eq!(
            clean("<ol type=\"disc\" start=\"x\"><li value=\"1.5\">a</li></ol>"),
            "<ol><li>a</li></ol>"
        );
        assert_eq!(
            clean("<td colspan=\"0\" rowspan=\"70000\" scope=\"all\">c</td>"),
            "c"
        );
        assert_eq!(
            clean("<p dir=\"sideways\" lang=\"english\">p</p>"),
            "<p>p</p>"
        );
        assert_eq!(
            clean("<code data-language=\"rust lang\">x</code><math display=\"inline\"></math>"),
            "<code>x</code><math></math>"
        );
    }

    #[test]
    fn styles() {
        assert_eq!(
            clean("<mark style=\"background-color:yellow;color:red;\">m</mark>"),
            "<mark style=\"color: red; background-color: yellow\">m</mark>"
        );
        assert_eq!(
            clean("<span style=\"color: #f00; font-size: 99px\">s</span>"),
            "<span>s</span>"
        );
        assert_eq!(clean("<p style=\"color: red\">p</p>"), "<p>p</p>");
    }

    #[test]
    fn cloze_only_where_allowed() {
        let html = "<span data-cloze=\"c1\" title=\"city\">Paris</span>";
        assert_eq!(
            to_html(&parse(html, true)),
            "<span title=\"city\" data-cloze=\"c1\">Paris</span>"
        );
        assert_eq!(clean(html), "<span title=\"city\">Paris</span>");
        let nested = "<span data-cloze=\"c1\">a<span data-cloze=\"c2\">b</span></span>";
        assert_eq!(cloze_ids(&parse(nested, true)), ["c1"]);
        let bad = "<b data-cloze=\"c1\">x</b><span data-cloze=\"a:b\">y</span>";
        assert!(cloze_ids(&parse(bad, true)).is_empty());
    }

    #[test]
    fn html_inside_math_goes_with_its_content() {
        // A cloze answer inside math never reaches the card.
        let html =
            "x <math><mi><span data-cloze=\"c1\">SECRET</span></mi><mtext>a<br>b</mtext></math>";
        let nodes = parse(html, true);
        assert!(cloze_ids(&nodes).is_empty());
        assert_eq!(to_html(&nodes), "x <math><mi></mi><mtext>ab</mtext></math>");
        assert_eq!(
            clean(
                "<math display=\"block\"><mi mathvariant=\"bold\">x</mi><semantics><mn>2</mn><annotation>2</annotation></semantics></math>"
            ),
            "<math display=\"block\"><mi mathvariant=\"bold\">x</mi><mn>2</mn></math>"
        );
        // MathML names outside `math` are not MathML.
        assert_eq!(clean("<mi>x</mi>"), "x");
    }

    #[test]
    fn deep_content_goes() {
        let deep = "<span>".repeat(80) + "<span data-cloze=\"c1\">SECRET</span>";
        let html = format!("<span data-cloze=\"c1\">a</span> {deep}");
        let out = to_html(&parse(&html, true));
        assert!(!out.contains("SECRET"));
        let many = "<div>".repeat(2_000) + "deep" + &"</div>".repeat(2_000);
        assert!(clean(&many).matches("<div>").count() <= crate::MAX_DEPTH);
    }

    #[test]
    fn reports_trees_that_differ_from_the_markup() {
        let ok = [
            "<p>a</p><p>b",
            "<ul><li>a<li>b</ul>",
            "<table><tr><td>a<td>b</table>",
            "<p>a<div>b</div>",
            "<ruby>私<rp>(</rp><rt>わたし</rt><rp>)</rp></ruby>",
            "<math><mi>x</mi><mspace/></math>",
            "a &amp; b &lt; c",
        ];
        for html in ok {
            assert!(!super::parse_checked(html, false).parse_error, "{html}");
        }
        let bad = [
            // `div` closes `span` and `p`; `</p>` then makes an empty `p`.
            "<p><span>a<div>b</div></span></p>",
            "<b><i>x</b></i>",
            "<td>x</td>",
            "<table>text</table>",
            "<span>a",
            "</p>",
        ];
        for html in bad {
            assert!(super::parse_checked(html, false).parse_error, "{html}");
        }
        assert!(super::parse_checked(&"<b>".repeat(70), false).too_deep);
        assert!(!super::parse_checked(&"<b>".repeat(60), false).too_deep);
    }

    #[test]
    fn escaping_round_trips() {
        assert_eq!(
            clean("<span title='a\"b&lt;'>x &gt; y</span>"),
            "<span title=\"a&quot;b&lt;\">x &gt; y</span>"
        );
    }

    #[test]
    fn tables_and_lists() {
        assert_eq!(
            clean("<ol start=\"3\" reversed type=\"a\" class=\"x\"><li value=\"7\">a</li></ol>"),
            "<ol start=\"3\" type=\"a\" reversed><li value=\"7\">a</li></ol>"
        );
        assert_eq!(
            clean(
                "<table><tr><th scope=\"col\" colspan=\"2\" rowspan=\"0\" width=\"9\">h</th></tr></table>"
            ),
            "<table><tbody><tr><th colspan=\"2\" rowspan=\"0\" scope=\"col\">h</th></tr></tbody></table>"
        );
    }
}
