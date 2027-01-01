// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure-Rust CSS selector parser, specificity calculator, and DOM matcher (zero MPL deps).

use serde::Serialize;

use crate::dom::{Dom, NodeId, NodeKind};

/// Selector specificity tuple `(id_count, class_attr_pseudo_count, type_pseudo_el_count)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Specificity(pub u16, pub u16, pub u16);

impl Specificity {
    fn add(&mut self, other: Self) {
        self.0 = self.0.saturating_add(other.0);
        self.1 = self.1.saturating_add(other.1);
        self.2 = self.2.saturating_add(other.2);
    }
}

/// Combinator linking two adjacent compound selectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Combinator {
    /// Descendant (`A B`).
    Descendant,
    /// Child (`A > B`).
    Child,
    /// Next sibling (`A + B`).
    NextSibling,
    /// Subsequent sibling (`A ~ B`).
    SubsequentSibling,
}

/// Supported CSS pseudo-elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PseudoElement {
    /// `::before`
    Before,
    /// `::after`
    After,
    /// `::marker`
    Marker,
    /// `::footnote-call`
    FootnoteCall,
    /// `::footnote-marker`
    FootnoteMarker,
    /// `::first-line`
    FirstLine,
    /// `::first-letter`
    FirstLetter,
}

/// Attribute comparison operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AttrOp {
    /// `[attr]`
    Exists,
    /// `[attr="val"]`
    Exact,
    /// `[attr~="val"]`
    Includes,
    /// `[attr|="val"]`
    DashMatch,
    /// `[attr^="prefix"]`
    Prefix,
    /// `[attr$="suffix"]`
    Suffix,
    /// `[attr*="substr"]`
    Substring,
}

/// One simple selector inside a [`CompoundSelector`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum SimpleSelector {
    /// `*`
    Universal,
    /// Element local tag name (lowercased).
    Type(String),
    /// `#id`
    Id(String),
    /// `.class`
    Class(String),
    /// Attribute selector `[name op value]`.
    Attr {
        /// Attribute name (ASCII lowercased).
        name: String,
        /// Matching operator.
        op: AttrOp,
        /// Comparison value (empty for [`AttrOp::Exists`]).
        value: String,
        /// Whether `i` flag was specified.
        case_insensitive: bool,
    },
    /// `:root`
    Root,
    /// `:first-child`
    FirstChild,
    /// `:last-child`
    LastChild,
    /// `:only-child`
    OnlyChild,
    /// `:first-of-type`
    FirstOfType,
    /// `:last-of-type`
    LastOfType,
    /// `:nth-child(an+b)`
    NthChild {
        /// Coefficient `a`.
        a: i32,
        /// Offset `b`.
        b: i32,
    },
    /// `:empty`
    Empty,
    /// `:checked`
    Checked,
    /// `:not(...)`
    Not(SelectorList),
    /// `:is(...)`
    Is(SelectorList),
    /// `:where(...)` (zero specificity)
    Where(SelectorList),
    /// Interactive or non-print pseudo-classes (`:hover`, `:focus`, `:host`, etc.).
    NeverMatchInPrint,
}

/// Conjunction of simple selectors targeting a single element.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CompoundSelector {
    /// Simple selectors that must all match.
    pub simples: Vec<SimpleSelector>,
}

/// One complex selector (chain of compound selectors + optional trailing pseudo-element).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComplexSelector {
    /// Ordered from leftmost to rightmost; combinator connects `parts[i]` to `parts[i+1]`.
    pub parts: Vec<(CompoundSelector, Option<Combinator>)>,
    /// Optional trailing pseudo-element.
    pub pseudo_element: Option<PseudoElement>,
    /// Precomputed CSS specificity.
    pub specificity: Specificity,
}

/// Comma-separated list of [`ComplexSelector`] values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SelectorList(pub Vec<ComplexSelector>);

const MAX_SELECTOR_NESTING: usize = 16;
const MAX_SELECTOR_PARTS: usize = 32;
const MAX_SELECTOR_MATCH_STEPS: usize = 4096;

/// Parse a comma-separated CSS selector list, skipping invalid individual selectors.
pub fn parse_selector_list(raw: &str) -> SelectorList {
    parse_selector_list_depth(raw, 0)
}

fn parse_selector_list_depth(raw: &str, depth: usize) -> SelectorList {
    if depth >= MAX_SELECTOR_NESTING {
        return SelectorList(Vec::new());
    }
    let mut out = Vec::new();
    for part in split_selector_list(raw) {
        if let Some(sel) = parse_complex_selector_depth(part, depth) {
            out.push(sel);
        }
    }
    SelectorList(out)
}

fn split_selector_list(raw: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut start = 0usize;

    for (idx, ch) in raw.char_indices() {
        if let Some(q) = quote {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            ',' if paren == 0 && bracket == 0 => {
                let slice = raw[start..idx].trim();
                if !slice.is_empty() {
                    parts.push(slice);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = raw[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

struct SelCursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> SelCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) -> bool {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_ascii_whitespace() {
                self.pos += ch.len_utf8();
            } else if self.rest().starts_with("/*") {
                if let Some(end) = self.rest().find("*/") {
                    self.pos += end + 2;
                } else {
                    self.pos = self.src.len();
                }
            } else {
                break;
            }
        }
        self.pos > start
    }

    fn read_ident(&mut self) -> Option<String> {
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            if ch == '\\' {
                self.bump();
                if let Some(esc) = self.bump() {
                    out.push(esc);
                }
            } else if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') || !ch.is_ascii() {
                out.push(ch);
                self.bump();
            } else {
                break;
            }
        }
        (!out.is_empty()).then_some(out)
    }

    fn read_balanced(&mut self, open: char, close: char) -> Option<&'a str> {
        if self.bump()? != open {
            return None;
        }
        let start = self.pos;
        let mut depth = 1usize;
        let mut quote: Option<char> = None;
        let mut escape = false;
        while let Some(ch) = self.bump() {
            if let Some(q) = quote {
                if escape {
                    escape = false;
                } else if ch == '\\' {
                    escape = true;
                } else if ch == q {
                    quote = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => quote = Some(ch),
                c if c == open => depth += 1,
                c if c == close => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&self.src[start..self.pos - ch.len_utf8()]);
                    }
                }
                _ => {}
            }
        }
        None
    }
}

fn parse_complex_selector_depth(raw: &str, depth: usize) -> Option<ComplexSelector> {
    if depth >= MAX_SELECTOR_NESTING {
        return None;
    }
    let mut cur = SelCursor::new(raw.trim());
    let mut parts: Vec<(CompoundSelector, Option<Combinator>)> = Vec::new();
    let mut pseudo_element: Option<PseudoElement> = None;
    let mut specificity = Specificity::default();

    cur.skip_ws();
    while !cur.rest().is_empty() {
        if parts.len() >= MAX_SELECTOR_PARTS {
            return None;
        }
        let (compound, pe) = parse_compound_selector_depth(&mut cur, &mut specificity, depth)?;
        if pe.is_some() {
            pseudo_element = pe;
        }
        if compound.simples.is_empty() && pe.is_none() {
            return None;
        }
        let had_ws = cur.skip_ws();
        if cur.rest().is_empty() {
            parts.push((compound, None));
            break;
        }
        let comb = match cur.peek()? {
            '>' => {
                cur.bump();
                cur.skip_ws();
                Combinator::Child
            }
            '+' => {
                cur.bump();
                cur.skip_ws();
                Combinator::NextSibling
            }
            '~' => {
                cur.bump();
                cur.skip_ws();
                Combinator::SubsequentSibling
            }
            _ if had_ws => Combinator::Descendant,
            _ => return None,
        };
        parts.push((compound, Some(comb)));
    }

    if parts.is_empty() {
        return None;
    }
    Some(ComplexSelector {
        parts,
        pseudo_element,
        specificity,
    })
}

const MAX_COMPOUND_SIMPLES: usize = 32;

fn parse_compound_selector_depth(
    cur: &mut SelCursor<'_>,
    spec: &mut Specificity,
    depth: usize,
) -> Option<(CompoundSelector, Option<PseudoElement>)> {
    let mut simples = Vec::new();
    let mut pseudo_element = None;

    while let Some(ch) = cur.peek() {
        if simples.len() >= MAX_COMPOUND_SIMPLES {
            return None;
        }
        match ch {
            '*' => {
                cur.bump();
                simples.push(SimpleSelector::Universal);
            }
            '#' => {
                cur.bump();
                let id = cur.read_ident()?;
                spec.0 = spec.0.saturating_add(1);
                simples.push(SimpleSelector::Id(id));
            }
            '.' => {
                cur.bump();
                let class = cur.read_ident()?;
                spec.1 = spec.1.saturating_add(1);
                simples.push(SimpleSelector::Class(class));
            }
            '[' => {
                let inner = cur.read_balanced('[', ']')?;
                let attr = parse_attr_selector(inner)?;
                spec.1 = spec.1.saturating_add(1);
                simples.push(attr);
            }
            ':' => {
                cur.bump();
                let double_colon = cur.peek() == Some(':');
                if double_colon {
                    cur.bump();
                }
                let name = cur.read_ident()?.to_ascii_lowercase();
                if double_colon
                    || matches!(
                        name.as_str(),
                        "before" | "after" | "first-line" | "first-letter"
                    )
                {
                    pseudo_element = match name.as_str() {
                        "before" => Some(PseudoElement::Before),
                        "after" => Some(PseudoElement::After),
                        "marker" => Some(PseudoElement::Marker),
                        "footnote-call" => Some(PseudoElement::FootnoteCall),
                        "footnote-marker" => Some(PseudoElement::FootnoteMarker),
                        "first-line" => Some(PseudoElement::FirstLine),
                        "first-letter" => Some(PseudoElement::FirstLetter),
                        _ => return None,
                    };
                    spec.2 = spec.2.saturating_add(1);
                    // Allow standalone `::footnote-call` without an element selector.
                    if simples.is_empty() {
                        simples.push(SimpleSelector::Universal);
                    }
                    continue;
                }
                let args = if cur.peek() == Some('(') {
                    Some(cur.read_balanced('(', ')')?)
                } else {
                    None
                };
                let (sel, add_spec) = parse_pseudo_class_depth(&name, args, depth)?;
                spec.add(add_spec);
                simples.push(sel);
            }
            c if c.is_ascii_whitespace() || matches!(c, '>' | '+' | '~') => break,
            c if c.is_ascii_alphabetic() || matches!(c, '-' | '_') || !c.is_ascii() => {
                let tag = cur.read_ident()?.to_ascii_lowercase();
                spec.2 = spec.2.saturating_add(1);
                simples.push(SimpleSelector::Type(tag));
            }
            _ => return None,
        }
    }

    Some((CompoundSelector { simples }, pseudo_element))
}

fn parse_attr_selector(raw: &str) -> Option<SimpleSelector> {
    let mut cur = SelCursor::new(raw.trim());
    cur.skip_ws();
    let name = cur.read_ident()?.to_ascii_lowercase();
    cur.skip_ws();
    if cur.rest().is_empty() {
        return Some(SimpleSelector::Attr {
            name,
            op: AttrOp::Exists,
            value: String::new(),
            case_insensitive: false,
        });
    }
    let op = if cur.rest().starts_with("~=") {
        cur.pos += 2;
        AttrOp::Includes
    } else if cur.rest().starts_with("|=") {
        cur.pos += 2;
        AttrOp::DashMatch
    } else if cur.rest().starts_with("^=") {
        cur.pos += 2;
        AttrOp::Prefix
    } else if cur.rest().starts_with("$=") {
        cur.pos += 2;
        AttrOp::Suffix
    } else if cur.rest().starts_with("*=") {
        cur.pos += 2;
        AttrOp::Substring
    } else if cur.peek() == Some('=') {
        cur.bump();
        AttrOp::Exact
    } else {
        return None;
    };
    cur.skip_ws();
    let value = if let Some(q @ ('"' | '\'')) = cur.peek() {
        cur.bump();
        let mut s = String::new();
        while let Some(ch) = cur.bump() {
            if ch == '\\' {
                if let Some(esc) = cur.bump() {
                    s.push(esc);
                }
            } else if ch == q {
                break;
            } else {
                s.push(ch);
            }
        }
        s
    } else {
        cur.read_ident()?
    };
    cur.skip_ws();
    let case_insensitive = if let Some(flag) = cur.peek() {
        matches!(flag, 'i' | 'I')
    } else {
        false
    };
    Some(SimpleSelector::Attr {
        name,
        op,
        value,
        case_insensitive,
    })
}

fn max_specificity(list: &SelectorList) -> Specificity {
    list.0
        .iter()
        .map(|s| s.specificity)
        .max()
        .unwrap_or_default()
}

fn parse_pseudo_class_depth(
    name: &str,
    args: Option<&str>,
    depth: usize,
) -> Option<(SimpleSelector, Specificity)> {
    match name {
        "root" => Some((SimpleSelector::Root, Specificity(0, 1, 0))),
        "first-child" => Some((SimpleSelector::FirstChild, Specificity(0, 1, 0))),
        "last-child" => Some((SimpleSelector::LastChild, Specificity(0, 1, 0))),
        "only-child" => Some((SimpleSelector::OnlyChild, Specificity(0, 1, 0))),
        "first-of-type" => Some((SimpleSelector::FirstOfType, Specificity(0, 1, 0))),
        "last-of-type" => Some((SimpleSelector::LastOfType, Specificity(0, 1, 0))),
        "empty" => Some((SimpleSelector::Empty, Specificity(0, 1, 0))),
        "checked" => Some((SimpleSelector::Checked, Specificity(0, 1, 0))),
        "nth-child" => {
            let (a, b) = parse_an_plus_b(args?)?;
            Some((SimpleSelector::NthChild { a, b }, Specificity(0, 1, 0)))
        }
        "not" => {
            if depth + 1 >= MAX_SELECTOR_NESTING {
                return None;
            }
            let list = parse_selector_list_depth(args?, depth + 1);
            let spec = max_specificity(&list);
            Some((SimpleSelector::Not(list), spec))
        }
        "is" => {
            if depth + 1 >= MAX_SELECTOR_NESTING {
                return None;
            }
            let list = parse_selector_list_depth(args?, depth + 1);
            let spec = max_specificity(&list);
            Some((SimpleSelector::Is(list), spec))
        }
        "where" => {
            if depth + 1 >= MAX_SELECTOR_NESTING {
                return None;
            }
            let list = parse_selector_list_depth(args?, depth + 1);
            Some((SimpleSelector::Where(list), Specificity(0, 0, 0)))
        }
        // Interactive/non-print pseudo-classes parse cleanly but never match during print cascade.
        "hover" | "focus" | "focus-visible" | "focus-within" | "active" | "visited" | "target"
        | "host" | "disabled" | "enabled" => {
            Some((SimpleSelector::NeverMatchInPrint, Specificity(0, 1, 0)))
        }
        _ => Some((SimpleSelector::NeverMatchInPrint, Specificity(0, 1, 0))),
    }
}

fn parse_an_plus_b(raw: &str) -> Option<(i32, i32)> {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    if s == "odd" {
        return Some((2, 1));
    }
    if s == "even" {
        return Some((2, 0));
    }
    if let Ok(b) = s.parse::<i32>() {
        return Some((0, b));
    }
    let (a_str, b_str) = s.split_once('n')?;
    let a = match a_str {
        "" | "+" => 1,
        "-" => -1,
        other => other.parse::<i32>().ok()?,
    };
    let b = if b_str.is_empty() {
        0
    } else {
        b_str.parse::<i32>().ok()?
    };
    Some((a, b))
}

#[derive(Debug, Clone, Copy, Default)]
struct ElemSiblingMeta {
    prev_elem: Option<NodeId>,
    next_elem: Option<NodeId>,
    elem_pos: usize,
    elem_count: usize,
    is_elem_child: bool,
}

/// Precomputed $O(1)$ element-sibling and `:root` lookup table built once per cascade pass.
pub(crate) struct DomSiblingIndex {
    document_element: Option<NodeId>,
    meta: Vec<ElemSiblingMeta>,
}

impl DomSiblingIndex {
    pub(crate) fn new(dom: &Dom) -> Self {
        let n = dom.nodes.len();
        let mut meta = vec![ElemSiblingMeta::default(); n];
        for parent in &dom.nodes {
            let mut elem_count = 0usize;
            for &c in &parent.children {
                if matches!(dom.nodes[c.0].kind, NodeKind::Element(_)) {
                    elem_count += 1;
                }
            }
            if elem_count == 0 {
                continue;
            }
            let mut prev: Option<NodeId> = None;
            let mut pos = 0usize;
            for &c in &parent.children {
                if matches!(dom.nodes[c.0].kind, NodeKind::Element(_)) {
                    meta[c.0] = ElemSiblingMeta {
                        prev_elem: prev,
                        next_elem: None,
                        elem_pos: pos,
                        elem_count,
                        is_elem_child: true,
                    };
                    if let Some(p) = prev {
                        meta[p.0].next_elem = Some(c);
                    }
                    prev = Some(c);
                    pos += 1;
                }
            }
        }
        Self {
            document_element: dom.document_element(),
            meta,
        }
    }

    #[inline]
    fn get(&self, id: NodeId) -> Option<ElemSiblingMeta> {
        self.meta.get(id.0).copied().filter(|m| m.is_elem_child)
    }
}

/// Return whether `node` matches `sel` (ignoring any trailing pseudo-element, which callers check).
pub fn matches_selector(dom: &Dom, node: NodeId, sel: &ComplexSelector) -> bool {
    let mut steps = MAX_SELECTOR_MATCH_STEPS;
    matches_selector_bounded(dom, None, node, sel, 0, &mut steps)
}

/// Like [`matches_selector`], using a precomputed [`DomSiblingIndex`] for $O(1)$ sibling queries.
pub(crate) fn matches_selector_with_index(
    dom: &Dom,
    sib_index: &DomSiblingIndex,
    node: NodeId,
    sel: &ComplexSelector,
) -> bool {
    let mut steps = MAX_SELECTOR_MATCH_STEPS;
    matches_selector_bounded(dom, Some(sib_index), node, sel, 0, &mut steps)
}

fn matches_selector_bounded(
    dom: &Dom,
    sib_index: Option<&DomSiblingIndex>,
    node: NodeId,
    sel: &ComplexSelector,
    depth: usize,
    steps: &mut usize,
) -> bool {
    if depth >= MAX_SELECTOR_NESTING
        || *steps == 0
        || dom.element(node).is_none()
        || sel.parts.is_empty()
    {
        return false;
    }
    match_parts_from(
        dom,
        sib_index,
        node,
        &sel.parts,
        sel.parts.len() - 1,
        depth,
        steps,
    )
}

/// Zero-allocation previous element sibling lookup, charging scanned siblings to `steps` when
/// no [`DomSiblingIndex`] is available.
fn prev_element_sibling(
    dom: &Dom,
    sib_index: Option<&DomSiblingIndex>,
    node: NodeId,
    steps: &mut usize,
) -> Option<NodeId> {
    if let Some(idx) = sib_index {
        return idx.get(node)?.prev_elem;
    }
    let parent_id = dom.node(node).parent?;
    let children = &dom.node(parent_id).children;
    let mut last_elem: Option<NodeId> = None;
    for &c in children {
        if *steps == 0 {
            return None;
        }
        *steps -= 1;
        if c == node {
            return last_elem;
        }
        if matches!(dom.node(c).kind, NodeKind::Element(_)) {
            last_elem = Some(c);
        }
    }
    None
}

/// Zero-allocation `(pos, count)` of `node` among its parent's element children.
fn element_child_pos_and_count(
    dom: &Dom,
    sib_index: Option<&DomSiblingIndex>,
    node: NodeId,
    steps: &mut usize,
) -> Option<(usize, usize)> {
    if let Some(idx) = sib_index {
        let m = idx.get(node)?;
        return Some((m.elem_pos, m.elem_count));
    }
    let parent_id = dom.node(node).parent?;
    let children = &dom.node(parent_id).children;
    let mut pos: Option<usize> = None;
    let mut count = 0usize;
    for &c in children {
        if *steps == 0 {
            return None;
        }
        *steps -= 1;
        if matches!(dom.node(c).kind, NodeKind::Element(_)) {
            if c == node {
                pos = Some(count);
            }
            count += 1;
        }
    }
    Some((pos?, count))
}

fn match_parts_from(
    dom: &Dom,
    sib_index: Option<&DomSiblingIndex>,
    node: NodeId,
    parts: &[(CompoundSelector, Option<Combinator>)],
    idx: usize,
    depth: usize,
    steps: &mut usize,
) -> bool {
    if *steps == 0 {
        return false;
    }
    *steps -= 1;
    if !matches_compound_bounded(dom, sib_index, node, &parts[idx].0, depth, steps) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    let comb = parts[idx - 1].1.unwrap_or(Combinator::Descendant);
    match comb {
        Combinator::Descendant => {
            let mut cur = dom.node(node).parent;
            while let Some(anc) = cur {
                if *steps == 0 {
                    return false;
                }
                if dom.element(anc).is_some()
                    && match_parts_from(dom, sib_index, anc, parts, idx - 1, depth, steps)
                {
                    return true;
                }
                cur = dom.node(anc).parent;
            }
            false
        }
        Combinator::Child => {
            let Some(parent) = dom.node(node).parent else {
                return false;
            };
            dom.element(parent).is_some()
                && match_parts_from(dom, sib_index, parent, parts, idx - 1, depth, steps)
        }
        Combinator::NextSibling => {
            let Some(prev) = prev_element_sibling(dom, sib_index, node, steps) else {
                return false;
            };
            match_parts_from(dom, sib_index, prev, parts, idx - 1, depth, steps)
        }
        Combinator::SubsequentSibling => {
            if let Some(sidx) = sib_index {
                let mut cur = sidx.get(node).and_then(|m| m.prev_elem);
                while let Some(sib) = cur {
                    if *steps == 0 {
                        return false;
                    }
                    if match_parts_from(dom, sib_index, sib, parts, idx - 1, depth, steps) {
                        return true;
                    }
                    cur = sidx.get(sib).and_then(|m| m.prev_elem);
                }
                false
            } else {
                let Some(parent_id) = dom.node(node).parent else {
                    return false;
                };
                let children = &dom.node(parent_id).children;
                let Some(node_child_idx) = children.iter().position(|&c| c == node) else {
                    return false;
                };
                for &sib in children[..node_child_idx].iter().rev() {
                    if *steps == 0 {
                        return false;
                    }
                    if dom.element(sib).is_some()
                        && match_parts_from(dom, None, sib, parts, idx - 1, depth, steps)
                    {
                        return true;
                    }
                }
                false
            }
        }
    }
}

/// Return whether `node` matches every simple selector in `comp`.
pub fn matches_compound(dom: &Dom, node: NodeId, comp: &CompoundSelector) -> bool {
    let mut steps = MAX_SELECTOR_MATCH_STEPS;
    matches_compound_bounded(dom, None, node, comp, 0, &mut steps)
}

fn attr_eq(a: &str, b: &str, ci: bool) -> bool {
    if ci {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn attr_starts_with(a: &str, b: &str, ci: bool) -> bool {
    if ci {
        a.as_bytes()
            .get(..b.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(b.as_bytes()))
    } else {
        a.starts_with(b)
    }
}

fn attr_ends_with(a: &str, b: &str, ci: bool) -> bool {
    if ci {
        a.len() >= b.len() && a.as_bytes()[a.len() - b.len()..].eq_ignore_ascii_case(b.as_bytes())
    } else {
        a.ends_with(b)
    }
}

fn attr_contains(a: &str, b: &str, ci: bool) -> bool {
    if ci {
        crate::css::values::find_ascii_ci(a, b).is_some()
    } else {
        a.contains(b)
    }
}

fn matches_compound_bounded(
    dom: &Dom,
    sib_index: Option<&DomSiblingIndex>,
    node: NodeId,
    comp: &CompoundSelector,
    depth: usize,
    steps: &mut usize,
) -> bool {
    let Some(el) = dom.element(node) else {
        return false;
    };
    for simple in &comp.simples {
        if *steps == 0 {
            return false;
        }
        *steps -= 1;
        let matched = match simple {
            SimpleSelector::Universal => true,
            SimpleSelector::Type(tag) => el.tag == *tag,
            SimpleSelector::Id(id) => el.id.as_deref() == Some(id.as_str()),
            SimpleSelector::Class(class) => el.has_class(class),
            SimpleSelector::Attr {
                name,
                op,
                value,
                case_insensitive,
            } => {
                let Some(actual) = el.attr(name) else {
                    return false;
                };
                let ci = *case_insensitive;
                match op {
                    AttrOp::Exists => true,
                    AttrOp::Exact => attr_eq(actual, value, ci),
                    AttrOp::Includes => {
                        !value.is_empty()
                            && actual.split_whitespace().any(|tok| attr_eq(tok, value, ci))
                    }
                    AttrOp::DashMatch => {
                        attr_eq(actual, value, ci)
                            || (attr_starts_with(actual, value, ci)
                                && actual.as_bytes().get(value.len()) == Some(&b'-'))
                    }
                    AttrOp::Prefix => !value.is_empty() && attr_starts_with(actual, value, ci),
                    AttrOp::Suffix => !value.is_empty() && attr_ends_with(actual, value, ci),
                    AttrOp::Substring => !value.is_empty() && attr_contains(actual, value, ci),
                }
            }
            SimpleSelector::Root => match sib_index {
                Some(idx) => idx.document_element == Some(node),
                None => dom.document_element() == Some(node),
            },
            SimpleSelector::FirstChild => element_child_pos_and_count(dom, sib_index, node, steps)
                .is_some_and(|(p, _)| p == 0),
            SimpleSelector::LastChild => element_child_pos_and_count(dom, sib_index, node, steps)
                .is_some_and(|(p, cnt)| p + 1 == cnt),
            SimpleSelector::OnlyChild => element_child_pos_and_count(dom, sib_index, node, steps)
                .is_some_and(|(_, cnt)| cnt == 1),
            SimpleSelector::FirstOfType => {
                let mut found_earlier = false;
                if let Some(sidx) = sib_index {
                    let mut cur = sidx.get(node).and_then(|m| m.prev_elem);
                    while let Some(sib) = cur {
                        if *steps == 0 {
                            return false;
                        }
                        *steps -= 1;
                        if dom.element(sib).is_some_and(|se| se.tag == el.tag) {
                            found_earlier = true;
                            break;
                        }
                        cur = sidx.get(sib).and_then(|m| m.prev_elem);
                    }
                    !found_earlier && sidx.get(node).is_some()
                } else if let Some(parent_id) = dom.node(node).parent {
                    let mut reached = false;
                    for &sib in &dom.node(parent_id).children {
                        if *steps == 0 {
                            return false;
                        }
                        *steps -= 1;
                        if sib == node {
                            reached = true;
                            break;
                        }
                        if dom.element(sib).is_some_and(|se| se.tag == el.tag) {
                            found_earlier = true;
                            break;
                        }
                    }
                    reached && !found_earlier
                } else {
                    false
                }
            }
            SimpleSelector::LastOfType => {
                let mut found_later = false;
                if let Some(sidx) = sib_index {
                    let mut cur = sidx.get(node).and_then(|m| m.next_elem);
                    while let Some(sib) = cur {
                        if *steps == 0 {
                            return false;
                        }
                        *steps -= 1;
                        if dom.element(sib).is_some_and(|se| se.tag == el.tag) {
                            found_later = true;
                            break;
                        }
                        cur = sidx.get(sib).and_then(|m| m.next_elem);
                    }
                    !found_later && sidx.get(node).is_some()
                } else if let Some(parent_id) = dom.node(node).parent {
                    let mut after = false;
                    for &sib in &dom.node(parent_id).children {
                        if *steps == 0 {
                            return false;
                        }
                        *steps -= 1;
                        if sib == node {
                            after = true;
                            continue;
                        }
                        if after && dom.element(sib).is_some_and(|se| se.tag == el.tag) {
                            found_later = true;
                            break;
                        }
                    }
                    after && !found_later
                } else {
                    false
                }
            }
            SimpleSelector::NthChild { a, b } => {
                element_child_pos_and_count(dom, sib_index, node, steps).is_some_and(|(p, _)| {
                    let Ok(idx) = i64::try_from(p.saturating_add(1)) else {
                        return false;
                    };
                    let a64 = i64::from(*a);
                    let b64 = i64::from(*b);
                    if a64 == 0 {
                        idx == b64
                    } else {
                        let diff = idx - b64;
                        diff % a64 == 0 && diff / a64 >= 0
                    }
                })
            }
            SimpleSelector::Empty => {
                dom.node(node)
                    .children
                    .iter()
                    .all(|&c| match &dom.node(c).kind {
                        NodeKind::Comment(_) => true,
                        NodeKind::Text(t) => t.is_empty(),
                        _ => false,
                    })
            }
            SimpleSelector::Checked => el.attr("checked").is_some(),
            SimpleSelector::Not(list) => !list
                .0
                .iter()
                .any(|s| matches_selector_bounded(dom, sib_index, node, s, depth + 1, steps)),
            SimpleSelector::Is(list) | SimpleSelector::Where(list) => list
                .0
                .iter()
                .any(|s| matches_selector_bounded(dom, sib_index, node, s, depth + 1, steps)),
            SimpleSelector::NeverMatchInPrint => false,
        };
        if !matched {
            return false;
        }
    }
    true
}
