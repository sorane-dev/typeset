// SPDX-License-Identifier: MIT OR Apache-2.0

//! Arena-backed, deterministic HTML5 DOM parsed via `html5ever`.

use std::{borrow::Cow, cell::RefCell, fmt};

use html5ever::{ParseOpts, parse_document, tendril::TendrilSink};
use markup5ever::{
    Attribute, LocalName, Namespace, QualName,
    interface::tree_builder::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink},
};
use serde::Serialize;
use tendril::StrTendril;

/// Opaque index into [`Dom::nodes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct NodeId(pub usize);

/// Namespace classification for a DOM element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum NamespaceKind {
    /// HTML namespace (`http://www.w3.org/1999/xhtml`).
    Html,
    /// SVG namespace (`http://www.w3.org/2000/svg`).
    Svg,
    /// MathML namespace (`http://www.w3.org/1998/Math/MathML`).
    MathMl,
    /// Any other XML namespace.
    Other,
}

impl NamespaceKind {
    fn from_ns(ns: &Namespace) -> Self {
        match ns.as_ref() {
            "http://www.w3.org/1999/xhtml" => Self::Html,
            "http://www.w3.org/2000/svg" => Self::Svg,
            "http://www.w3.org/1998/Math/MathML" => Self::MathMl,
            _ => Self::Other,
        }
    }
}

/// Element metadata stored inside [`NodeKind::Element`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ElementData {
    /// ASCII-lowercased local tag name.
    pub tag: String,
    /// Element namespace classification.
    pub namespace: NamespaceKind,
    /// Element attributes in insertion order.
    pub attrs: Vec<(String, String)>,
    /// Cached value of the `id` attribute, if present and non-empty.
    pub id: Option<String>,
    /// Cached whitespace-split class tokens from the `class` attribute.
    pub classes: Vec<String>,
}

impl ElementData {
    /// Return the value of an attribute matched ASCII case-insensitively.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Return whether the element carries the given CSS class token.
    pub fn has_class(&self, class: &str) -> bool {
        self.classes.iter().any(|c| c == class)
    }

    fn refresh_caches(&mut self) {
        self.id = self.attr("id").filter(|s| !s.is_empty()).map(str::to_owned);
        const MAX_CLASSES_PER_ELEMENT: usize = 256;
        let classes = if let Some(raw) = self.attr("class") {
            let mut toks: Vec<&str> = Vec::new();
            let mut seen: Option<std::collections::HashSet<&str>> = None;
            for tok in raw.split_whitespace() {
                if toks.len() >= MAX_CLASSES_PER_ELEMENT {
                    break;
                }
                if let Some(ref mut set) = seen {
                    if set.insert(tok) {
                        toks.push(tok);
                    }
                } else if toks.len() >= 16 {
                    let mut set: std::collections::HashSet<&str> = toks.iter().copied().collect();
                    if set.insert(tok) {
                        toks.push(tok);
                    }
                    seen = Some(set);
                } else if !toks.contains(&tok) {
                    toks.push(tok);
                }
            }
            toks.into_iter().map(str::to_owned).collect()
        } else {
            Vec::new()
        };
        self.classes = classes;
    }
}

/// Payload variant for a DOM [`Node`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum NodeKind {
    /// Synthetic document root node.
    Document,
    /// Document type declaration.
    Doctype {
        /// Declared doctype name (e.g. `html`).
        name: String,
    },
    /// Element node with tag, namespace, and attributes.
    Element(ElementData),
    /// UTF-8 character data node (IVS sequences preserved verbatim).
    Text(String),
    /// Comment node.
    Comment(String),
}

/// A single node stored in the [`Dom`] arena.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Node {
    /// Node identifier.
    pub id: NodeId,
    /// Parent node identifier, if attached.
    pub parent: Option<NodeId>,
    /// Ordered child node identifiers.
    pub children: Vec<NodeId>,
    /// Node variant payload.
    pub kind: NodeKind,
}

/// Arena-allocated, `Rc`-free HTML5 document tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Dom {
    /// All allocated nodes indexed by [`NodeId`].
    pub nodes: Vec<Node>,
    /// Document root node identifier.
    pub root: NodeId,
}

impl Dom {
    /// Look up a node by [`NodeId`].
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0]
    }

    /// Return [`ElementData`] if `id` refers to an element node.
    pub fn element(&self, id: NodeId) -> Option<&ElementData> {
        match &self.nodes[id.0].kind {
            NodeKind::Element(data) => Some(data),
            _ => None,
        }
    }

    /// Return the root `html` element, if present.
    pub fn document_element(&self) -> Option<NodeId> {
        self.nodes[self.root.0]
            .children
            .iter()
            .copied()
            .find(|&id| self.element(id).is_some_and(|e| e.tag == "html"))
    }

    /// Return the document title from the first nonempty HTML head title.
    pub fn title(&self) -> Option<String> {
        let html = self.document_element()?;
        let head = self.node(html).children.iter().copied().find(|&id| {
            self.element(id)
                .is_some_and(|element| element.tag == "head")
        })?;
        self.node(head)
            .children
            .iter()
            .copied()
            .filter(|&id| {
                self.element(id)
                    .is_some_and(|element| element.tag == "title")
            })
            .map(|id| self.text_content(id).trim().to_owned())
            .find(|text| !text.is_empty())
    }

    /// Return the `body` element inside `html`, if present.
    pub fn body_element(&self) -> Option<NodeId> {
        let html = self.document_element()?;
        self.nodes[html.0]
            .children
            .iter()
            .copied()
            .find(|&id| self.element(id).is_some_and(|e| e.tag == "body"))
    }

    /// Return the `lang` attribute on the root `html` element, if present.
    pub fn lang(&self) -> Option<&str> {
        let html = self.document_element()?;
        self.attr(html, "lang")
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Return all non-empty `content` attribute values of `<meta name="...">` elements matching `name`
    /// (case-insensitively) in document order.
    pub fn meta_contents(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            if let Some(el) = self.element(id)
                && el.tag == "meta"
                && el.namespace == NamespaceKind::Html
                && el
                    .attr("name")
                    .is_some_and(|n| n.trim().eq_ignore_ascii_case(name))
                && let Some(content) = el.attr("content").map(str::trim).filter(|c| !c.is_empty())
            {
                out.push(content.to_owned());
            }
            for &child in self.nodes[id.0].children.iter().rev() {
                stack.push(child);
            }
        }
        out
    }

    /// Return the first non-empty `content` attribute value of `<meta name="...">` matching `name`.
    pub fn meta_content(&self, name: &str) -> Option<String> {
        self.meta_contents(name).into_iter().next()
    }

    /// Collect the text contents of all `style` elements in document order.
    pub fn extract_style_texts(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            if let Some(el) = self.element(id)
                && el.tag == "style"
                && el.namespace == NamespaceKind::Html
            {
                out.push(self.text_content(id));
                continue;
            }
            for &child in self.nodes[id.0].children.iter().rev() {
                stack.push(child);
            }
        }
        out
    }

    /// Return the attribute value of an element node, if present.
    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.element(id)?.attr(name)
    }

    /// Return whether an element node carries the given class token.
    pub fn has_class(&self, id: NodeId, class: &str) -> bool {
        self.element(id).is_some_and(|el| el.has_class(class))
    }

    /// Concatenate all descendant text nodes in tree order.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.append_text_content(id, &mut out, 0);
        out
    }

    fn append_text_content(&self, id: NodeId, out: &mut String, depth: usize) {
        const MAX_DOM_TRAVERSAL_DEPTH: usize = 256;
        if depth >= MAX_DOM_TRAVERSAL_DEPTH {
            return;
        }
        match &self.nodes[id.0].kind {
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Element(_) | NodeKind::Document => {
                for &child in &self.nodes[id.0].children {
                    self.append_text_content(child, out, depth + 1);
                }
            }
            NodeKind::Doctype { .. } | NodeKind::Comment(_) => {}
        }
    }

    /// Serialize an element subtree (such as embedded SVG or MathML) as well-formed XML.
    pub fn serialize_element_xml(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write_xml_node(id, &mut out, 0);
        out
    }

    fn write_xml_node(&self, id: NodeId, out: &mut String, depth: usize) {
        const MAX_DOM_TRAVERSAL_DEPTH: usize = 256;
        if depth >= MAX_DOM_TRAVERSAL_DEPTH {
            return;
        }
        let node = &self.nodes[id.0];
        match &node.kind {
            NodeKind::Text(t) => push_xml_escaped(t, out),
            NodeKind::Comment(_) => {
                // Omit HTML comments when serializing embedded SVG/MathML XML so HTML5 bogus
                // comments or `--` sequences cannot break XML well-formedness or smuggle elements.
            }
            NodeKind::Element(el) => {
                if !is_valid_xml_name(&el.tag) {
                    return;
                }
                out.push('<');
                out.push_str(&el.tag);
                for (k, v) in &el.attrs {
                    let key = k.trim();
                    if !is_valid_xml_name(key) {
                        continue;
                    }
                    out.push(' ');
                    out.push_str(key);
                    out.push_str("=\"");
                    push_xml_escaped(v, out);
                    out.push('"');
                }
                if node.children.is_empty() {
                    out.push_str("/>");
                } else {
                    out.push('>');
                    for &child in &node.children {
                        self.write_xml_node(child, out, depth + 1);
                    }
                    out.push_str("</");
                    out.push_str(&el.tag);
                    out.push('>');
                }
            }
            NodeKind::Document | NodeKind::Doctype { .. } => {
                for &child in &node.children {
                    self.write_xml_node(child, out, depth + 1);
                }
            }
        }
    }
}

fn is_valid_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

use crate::util::push_xml_escaped;

/// Parse an HTML5 document string into a deterministic arena [`Dom`].
pub fn parse_html(html: &str) -> Dom {
    parse_document(DomSink::new(), ParseOpts::default()).one(html)
}

#[derive(Clone)]
struct OwnedElemName(QualName);

impl fmt::Debug for OwnedElemName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl ElemName for OwnedElemName {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

/// Maximum number of DOM nodes allocated for a single parsed HTML document.
pub const MAX_DOM_NODES: usize = 500_000;

struct SinkState {
    nodes: Vec<Node>,
    qual_names: Vec<Option<QualName>>,
    template_contents: Vec<Option<NodeId>>,
    overflow_sink: Option<NodeId>,
    quirks_mode: QuirksMode,
}

impl SinkState {
    fn is_overflow(&self, id: NodeId) -> bool {
        self.overflow_sink == Some(id)
    }

    fn alloc(&mut self, kind: NodeKind, qname: Option<QualName>) -> NodeId {
        if self.nodes.len() >= MAX_DOM_NODES {
            if let Some(sink) = self.overflow_sink {
                return sink;
            }
            let id = NodeId(self.nodes.len());
            self.nodes.push(Node {
                id,
                parent: None,
                children: Vec::new(),
                kind: NodeKind::Comment(String::new()),
            });
            self.qual_names.push(None);
            self.template_contents.push(None);
            self.overflow_sink = Some(id);
            return id;
        }
        let id = NodeId(self.nodes.len());
        self.nodes.push(Node {
            id,
            parent: None,
            children: Vec::new(),
            kind,
        });
        self.qual_names.push(qname);
        self.template_contents.push(None);
        id
    }

    fn detach(&mut self, child: NodeId) {
        if self.is_overflow(child) {
            return;
        }
        if let Some(old_parent) = self.nodes[child.0].parent.take() {
            self.nodes[old_parent.0].children.retain(|&c| c != child);
        }
    }

    fn append_child(&mut self, parent: NodeId, child: NodeOrText<NodeId>) {
        if self.is_overflow(parent) {
            return;
        }
        match child {
            NodeOrText::AppendText(text) => {
                if let Some(&last_id) = self.nodes[parent.0].children.last()
                    && let NodeKind::Text(existing) = &mut self.nodes[last_id.0].kind
                {
                    existing.push_str(&text);
                    return;
                }
                let id = self.alloc(NodeKind::Text(text.to_string()), None);
                if self.is_overflow(id) {
                    return;
                }
                self.nodes[id.0].parent = Some(parent);
                self.nodes[parent.0].children.push(id);
            }
            NodeOrText::AppendNode(node_id) => {
                if self.is_overflow(node_id) {
                    return;
                }
                self.detach(node_id);
                if let Some(&last_id) = self.nodes[parent.0].children.last()
                    && last_id != node_id
                    && matches!(
                        (&self.nodes[last_id.0].kind, &self.nodes[node_id.0].kind),
                        (NodeKind::Text(_), NodeKind::Text(_))
                    )
                {
                    let extra = if let NodeKind::Text(ref mut new_text) = self.nodes[node_id.0].kind
                    {
                        std::mem::take(new_text)
                    } else {
                        String::new()
                    };
                    if let NodeKind::Text(ref mut prev_text) = self.nodes[last_id.0].kind {
                        prev_text.push_str(&extra);
                    }
                    return;
                }
                self.nodes[node_id.0].parent = Some(parent);
                self.nodes[parent.0].children.push(node_id);
            }
        }
    }
}

struct DomSink {
    state: RefCell<SinkState>,
    root: NodeId,
}

impl DomSink {
    fn new() -> Self {
        let mut state = SinkState {
            nodes: Vec::new(),
            qual_names: Vec::new(),
            template_contents: Vec::new(),
            overflow_sink: None,
            quirks_mode: QuirksMode::NoQuirks,
        };
        let root = state.alloc(NodeKind::Document, None);
        Self {
            state: RefCell::new(state),
            root,
        }
    }
}

impl TreeSink for DomSink {
    type Handle = NodeId;
    type Output = Dom;
    type ElemName<'a>
        = OwnedElemName
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        let state = self.state.into_inner();
        Dom {
            nodes: state.nodes,
            root: self.root,
        }
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        self.root
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        let state = self.state.borrow();
        let qn = state.qual_names[target.0]
            .clone()
            .unwrap_or_else(|| QualName::new(None, Namespace::from(""), LocalName::from("")));
        OwnedElemName(qn)
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        flags: ElementFlags,
    ) -> Self::Handle {
        let mut state = self.state.borrow_mut();
        let mut el = ElementData {
            tag: AsRef::<str>::as_ref(&name.local).to_ascii_lowercase(),
            namespace: NamespaceKind::from_ns(&name.ns),
            attrs: attrs
                .into_iter()
                .map(|a| {
                    (
                        AsRef::<str>::as_ref(&a.name.local).to_owned(),
                        a.value.to_string(),
                    )
                })
                .collect(),
            id: None,
            classes: Vec::new(),
        };
        el.refresh_caches();
        let id = state.alloc(NodeKind::Element(el), Some(name));
        if flags.template {
            let frag = state.alloc(NodeKind::Document, None);
            state.template_contents[id.0] = Some(frag);
        }
        id
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        self.state
            .borrow_mut()
            .alloc(NodeKind::Comment(text.to_string()), None)
    }

    fn create_pi(&self, _target: StrTendril, data: StrTendril) -> Self::Handle {
        self.state
            .borrow_mut()
            .alloc(NodeKind::Comment(data.to_string()), None)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        self.state.borrow_mut().append_child(*parent, child);
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self.state.borrow().nodes[element.0].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
        let mut state = self.state.borrow_mut();
        let id = state.alloc(
            NodeKind::Doctype {
                name: name.to_string(),
            },
            None,
        );
        if state.is_overflow(id) {
            return;
        }
        state.nodes[id.0].parent = Some(self.root);
        state.nodes[self.root.0].children.push(id);
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        let state = self.state.borrow();
        state.template_contents[target.0].unwrap_or(self.root)
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.state.borrow_mut().quirks_mode = mode;
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        let mut state = self.state.borrow_mut();
        if state.is_overflow(*sibling) {
            return;
        }
        let Some(parent) = state.nodes[sibling.0].parent else {
            return;
        };
        match new_node {
            NodeOrText::AppendText(text) => {
                let Some(pos) = state.nodes[parent.0]
                    .children
                    .iter()
                    .position(|&c| c == *sibling)
                else {
                    return;
                };
                if pos > 0 {
                    let prev_id = state.nodes[parent.0].children[pos - 1];
                    if let NodeKind::Text(existing) = &mut state.nodes[prev_id.0].kind {
                        existing.push_str(&text);
                        return;
                    }
                }
                let id = state.alloc(NodeKind::Text(text.to_string()), None);
                if state.is_overflow(id) {
                    return;
                }
                state.nodes[id.0].parent = Some(parent);
                state.nodes[parent.0].children.insert(pos, id);
            }
            NodeOrText::AppendNode(node_id) => {
                if state.is_overflow(node_id) {
                    return;
                }
                state.detach(node_id);
                let Some(pos) = state.nodes[parent.0]
                    .children
                    .iter()
                    .position(|&c| c == *sibling)
                else {
                    return;
                };
                if pos > 0 {
                    let prev_id = state.nodes[parent.0].children[pos - 1];
                    if prev_id != node_id
                        && matches!(
                            (&state.nodes[prev_id.0].kind, &state.nodes[node_id.0].kind),
                            (NodeKind::Text(_), NodeKind::Text(_))
                        )
                    {
                        let extra =
                            if let NodeKind::Text(ref mut new_text) = state.nodes[node_id.0].kind {
                                std::mem::take(new_text)
                            } else {
                                String::new()
                            };
                        if let NodeKind::Text(ref mut prev_text) = state.nodes[prev_id.0].kind {
                            prev_text.push_str(&extra);
                        }
                        return;
                    }
                }
                state.nodes[node_id.0].parent = Some(parent);
                state.nodes[parent.0].children.insert(pos, node_id);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut state = self.state.borrow_mut();
        if let NodeKind::Element(el) = &mut state.nodes[target.0].kind {
            let mut changed = false;
            for attr in attrs {
                let name = attr.name.local.as_ref();
                if !el.attrs.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)) {
                    el.attrs.push((name.to_owned(), attr.value.to_string()));
                    changed = true;
                }
            }
            if changed {
                el.refresh_caches();
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.state.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let mut state = self.state.borrow_mut();
        if state.is_overflow(*new_parent) {
            return;
        }
        let moved = std::mem::take(&mut state.nodes[node.0].children);
        for child in moved {
            if state.is_overflow(child) {
                continue;
            }
            state.nodes[child.0].parent = Some(*new_parent);
            state.nodes[new_parent.0].children.push(child);
        }
    }
}
