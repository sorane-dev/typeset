// SPDX-License-Identifier: MIT OR Apache-2.0

//! HTML5 DOM to EPUB 3.3 XHTML5 serializer with embedded image extraction,
//! cross-chapter link rewriting, SVG/MathML namespace preservation, footnote
//! semantic tagging, and heading outline collection.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;

use crate::{
    dom::{Dom, ElementData, NamespaceKind, NodeId, NodeKind},
    webpub::{MAX_LOCAL_IMAGE_BYTES, MAX_TOTAL_LOCAL_IMAGE_BYTES},
};

use super::{EpubAsset, EpubWritingMode};

/// Heading entry collected from a serialized chapter for `nav.xhtml` and `toc.ncx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TocHeading {
    pub(crate) level: u8,
    pub(crate) id: String,
    pub(crate) text: String,
}

/// Output of converting one HTML5 chapter into an EPUB 3.3 XHTML5 document.
#[derive(Debug, Clone)]
pub(crate) struct SerializedChapter {
    pub(crate) xhtml: String,
    pub(crate) headings: Vec<TocHeading>,
    pub(crate) has_svg: bool,
    pub(crate) has_mathml: bool,
}

/// Deduplicated pool of binary image assets extracted from `data:` URIs across chapters.
#[derive(Debug, Default)]
pub(crate) struct ExtractedImagePool {
    by_href: BTreeMap<String, EpubAsset>,
    total_bytes: usize,
}

impl ExtractedImagePool {
    pub(crate) fn into_assets(self) -> Vec<EpubAsset> {
        self.by_href.into_values().collect()
    }

    fn insert_data_uri(&mut self, uri: &str) -> Option<String> {
        let rest = strip_ascii_prefix_ci(uri, "data:")?;
        let (header, payload) = rest.split_once(',')?;
        let mut parts = header.split(';');
        let raw_mime = parts.next()?.trim().to_ascii_lowercase();
        let ext = match raw_mime.as_str() {
            "image/png" => "png",
            "image/jpeg" | "image/jpg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/svg+xml" => "svg",
            _ => return None,
        };
        let mime = if raw_mime == "image/jpg" {
            "image/jpeg"
        } else {
            raw_mime.as_str()
        };
        let is_base64 = parts.any(|p| p.trim().eq_ignore_ascii_case("base64"));

        let decoded = if is_base64 {
            let max_b64 = (MAX_LOCAL_IMAGE_BYTES / 3 + 2) * 4;
            if payload.len() > max_b64.saturating_add(max_b64 / 4).saturating_add(64) {
                return None;
            }
            let mut clean = String::with_capacity(payload.len().min(max_b64));
            for ch in payload.chars() {
                if !ch.is_ascii_whitespace() {
                    if clean.len() >= max_b64 {
                        return None;
                    }
                    clean.push(ch);
                }
            }
            base64::engine::general_purpose::STANDARD
                .decode(&clean)
                .ok()?
        } else if mime == "image/svg+xml" {
            if payload.len() > crate::svg_compat::MAX_SVG_BYTES.saturating_mul(3) {
                return None;
            }
            percent_decode_bytes_bounded(payload, crate::svg_compat::MAX_SVG_BYTES)?
        } else {
            return None;
        };

        let decoded = if mime == "image/svg+xml" {
            crate::svg_compat::sanitize_svg_for_epub(&decoded)?
        } else {
            decoded
        };

        if decoded.is_empty() || decoded.len() > MAX_LOCAL_IMAGE_BYTES {
            return None;
        }

        let hash = fnv1a_64(&decoded);
        let base_href = format!("images/img-{hash:016x}-{}.{ext}", decoded.len());
        let mut href = base_href;
        let mut collision_idx = 1usize;
        loop {
            if let Some(existing) = self.by_href.get(&href) {
                if existing.bytes == decoded && existing.media_type == mime {
                    break;
                }
                href = format!(
                    "images/img-{hash:016x}-{}-c{collision_idx}.{ext}",
                    decoded.len()
                );
                collision_idx += 1;
                if collision_idx > 1024 {
                    return None;
                }
            } else {
                if self.total_bytes.saturating_add(decoded.len()) > MAX_TOTAL_LOCAL_IMAGE_BYTES {
                    return None;
                }
                self.total_bytes += decoded.len();
                self.by_href.insert(
                    href.clone(),
                    EpubAsset {
                        href: href.clone(),
                        media_type: mime.to_owned(),
                        bytes: decoded,
                        properties: Vec::new(),
                    },
                );
                break;
            }
        }
        Some(format!("../{href}"))
    }
}

/// Convert a parsed HTML5 [`Dom`] into an EPUB 3.3 XHTML5 Content Document.
#[allow(clippy::too_many_arguments)]
pub(crate) fn serialize_chapter_xhtml(
    dom: &Dom,
    title: &str,
    lang: &str,
    writing_mode: EpubWritingMode,
    stylesheet_hrefs: &[&str],
    source_chapter_url: &str,
    chapter_url_map: &BTreeMap<String, String>,
    images: &mut ExtractedImagePool,
) -> SerializedChapter {
    let mut ctx = SerializeCtx {
        dom,
        source_chapter_url,
        chapter_url_map,
        images,
        headings: Vec::new(),
        id_targets: BTreeMap::new(),
        next_auto_id: 1,
        has_svg: false,
        has_mathml: false,
        in_footnotes: false,
    };

    // Index the same subtrees that will be written. A label may precede its target.
    let container = dom
        .body_element()
        .or_else(|| dom.document_element())
        .unwrap_or(dom.root);
    let children = dom
        .node(container)
        .children
        .iter()
        .copied()
        .filter(|&id| dom.element(id).is_none_or(|e| e.tag != "head"));
    for child in children.clone() {
        ctx.collect_existing_ids(child, 0);
    }
    let mut body_out = String::with_capacity(4096);
    for child in children {
        ctx.write_node(child, &mut body_out, 0, NamespaceKind::Html);
    }

    let html_class = writing_mode.html_class();
    let dir_attr = if writing_mode == EpubWritingMode::HorizontalRtl {
        " dir=\"rtl\""
    } else {
        ""
    };

    let mut doc = String::with_capacity(body_out.len() + 512);
    doc.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    doc.push_str("<!DOCTYPE html>\n");
    doc.push_str("<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"");
    push_xml_escaped(lang, &mut doc);
    doc.push_str("\" lang=\"");
    push_xml_escaped(lang, &mut doc);
    doc.push_str("\" class=\"");
    doc.push_str(html_class);
    doc.push('"');
    doc.push_str(dir_attr);
    doc.push_str(">\n<head>\n  <meta charset=\"utf-8\"/>\n  <title>");
    push_xml_escaped(title, &mut doc);
    doc.push_str("</title>\n");
    for href in stylesheet_hrefs {
        doc.push_str("  <link rel=\"stylesheet\" type=\"text/css\" href=\"");
        push_xml_escaped(href, &mut doc);
        doc.push_str("\"/>\n");
    }
    doc.push_str("</head>\n<body>\n");
    doc.push_str(&body_out);
    if !body_out.ends_with('\n') {
        doc.push('\n');
    }
    doc.push_str("</body>\n</html>\n");

    SerializedChapter {
        xhtml: doc,
        headings: ctx.headings,
        has_svg: ctx.has_svg,
        has_mathml: ctx.has_mathml,
    }
}

struct SerializeCtx<'a> {
    dom: &'a Dom,
    source_chapter_url: &'a str,
    chapter_url_map: &'a BTreeMap<String, String>,
    images: &'a mut ExtractedImagePool,
    headings: Vec<TocHeading>,
    id_targets: BTreeMap<&'a str, &'a ElementData>,
    next_auto_id: usize,
    has_svg: bool,
    has_mathml: bool,
    in_footnotes: bool,
}

impl<'a> SerializeCtx<'a> {
    fn collect_existing_ids(&mut self, id: NodeId, depth: usize) {
        if depth >= 256 {
            return;
        }
        let node = self.dom.node(id);
        if let NodeKind::Element(el) = &node.kind {
            if epub_tag_name(el).is_none() {
                return;
            }
            if let Some(existing) = el.id.as_deref() {
                self.id_targets.entry(existing).or_insert(el);
            }
        }
        for &child in &node.children {
            self.collect_existing_ids(child, depth + 1);
        }
    }

    /// Keep the text of labels for stripped controls, but omit dangling ID references.
    fn for_attribute(&self, tag: &str, value: &str) -> Option<String> {
        match tag {
            "label" => {
                let target = self.id_targets.get(value)?;
                // The other labelable controls are filtered by is_forbidden_epub_element.
                (target.namespace == NamespaceKind::Html
                    && matches!(target.tag.as_str(), "meter" | "output" | "progress"))
                .then(|| value.to_owned())
            }
            "output" => {
                // Unlike label, output accepts a space-separated list of IDs.
                let mut ids = String::new();
                for id in value
                    .split_ascii_whitespace()
                    .filter(|id| self.id_targets.contains_key(id))
                {
                    if !ids.is_empty() {
                        ids.push(' ');
                    }
                    ids.push_str(id);
                }
                (!ids.is_empty()).then_some(ids)
            }
            _ => None,
        }
    }

    fn alloc_heading_id(&mut self) -> String {
        loop {
            let candidate = format!("sec-{}", self.next_auto_id);
            self.next_auto_id += 1;
            // Generated IDs are unique by construction. Only authored IDs can collide.
            if !self.id_targets.contains_key(candidate.as_str()) {
                return candidate;
            }
        }
    }

    fn write_node(&mut self, id: NodeId, out: &mut String, depth: usize, parent_ns: NamespaceKind) {
        if depth >= 256 {
            return;
        }
        let node = self.dom.node(id);
        match &node.kind {
            NodeKind::Text(t) => push_xml_escaped(t, out),
            NodeKind::Comment(c) => {
                let sanitized = crate::svg_compat::sanitize_xml_comment_str(c);
                out.push_str("<!--");
                out.push_str(&sanitized);
                out.push_str("-->");
            }
            NodeKind::Doctype { .. } => {}
            NodeKind::Document => {
                for &child in &node.children {
                    self.write_node(child, out, depth + 1, parent_ns);
                }
            }
            NodeKind::Element(el) => self.write_element(id, el, out, depth, parent_ns),
        }
    }

    fn write_element(
        &mut self,
        id: NodeId,
        el: &ElementData,
        out: &mut String,
        depth: usize,
        parent_ns: NamespaceKind,
    ) {
        let Some(tag_name) = epub_tag_name(el) else {
            return;
        };

        if el.namespace == NamespaceKind::Svg || el.tag == "svg" {
            self.has_svg = true;
        }
        if el.namespace == NamespaceKind::MathMl || el.tag == "math" {
            self.has_mathml = true;
        }
        let is_void_html = el.namespace == NamespaceKind::Html && is_html_void_tag(&el.tag);

        // Assign or capture heading IDs for h1..h3 TOC generation.
        let heading_level = if el.namespace == NamespaceKind::Html {
            match el.tag.as_str() {
                "h1" => Some(1),
                "h2" => Some(2),
                "h3" => Some(3),
                _ => None,
            }
        } else {
            None
        };
        let mut injected_id: Option<String> = None;
        if let Some(level) = heading_level {
            let raw_text = self.dom.text_content(id);
            let text = collapse_ascii_whitespace(&raw_text);
            if !text.is_empty() {
                let hid = if let Some(existing) = el.id.as_deref().filter(|s| !s.is_empty()) {
                    existing.to_owned()
                } else {
                    let generated = self.alloc_heading_id();
                    injected_id = Some(generated.clone());
                    generated
                };
                self.headings.push(TocHeading {
                    level,
                    id: hid,
                    text,
                });
            }
        }

        // Track whether we are inside a footnotes section for EPUB popup footnote semantics.
        let prev_in_footnotes = self.in_footnotes;
        let is_footnotes_container = el.namespace == NamespaceKind::Html
            && (el.has_class("footnotes")
                || el.has_class("footnote-definition")
                || el.has_class("sorane-endnotes")
                || el.attr("role").map(str::trim) == Some("doc-endnotes"));
        if is_footnotes_container {
            self.in_footnotes = true;
        }

        out.push('<');
        out.push_str(tag_name);

        // Add XML namespaces when crossing into SVG or MathML subtrees.
        let needs_svg_ns = el.namespace == NamespaceKind::Svg && parent_ns != NamespaceKind::Svg;
        let needs_math_ns =
            el.namespace == NamespaceKind::MathMl && parent_ns != NamespaceKind::MathMl;
        if needs_svg_ns {
            out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
            if self.subtree_uses_xlink_href(id, 0) {
                out.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
            }
        } else if needs_math_ns {
            out.push_str(" xmlns=\"http://www.w3.org/1998/Math/MathML\"");
        }

        let mut seen_attrs: BTreeSet<String> = BTreeSet::new();
        let mut has_epub_type = false;
        let mut has_role = false;
        let is_table_align_el =
            el.namespace == NamespaceKind::Html && is_html_table_align_tag(&el.tag);
        let migrated_align_css: Option<&'static str> = if is_table_align_el {
            el.attrs
                .iter()
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("align"))
                .and_then(|(_, v)| table_align_css_decl(&el.tag, v))
        } else {
            None
        };
        let mut merged_align_into_style = false;

        for (raw_k, raw_v) in &el.attrs {
            let key = raw_k.trim();
            if !is_valid_epub_attr_name(key, el.namespace) {
                continue;
            }
            let key_lower = key.to_ascii_lowercase();
            // Strip event handlers (`on*`), `srcdoc`, `formaction`, and namespace overrides.
            if key_lower.starts_with("on")
                || key_lower == "xmlns"
                || key_lower.starts_with("xmlns:")
                || matches!(
                    key_lower.as_str(),
                    "srcdoc" | "formaction" | "xlink:actuate"
                )
            {
                continue;
            }
            // Replace obsolete HTML4 `align` attributes on table elements with inline CSS.
            if is_table_align_el && key_lower == "align" {
                continue;
            }
            let dedup_key = if el.namespace == NamespaceKind::Html {
                key_lower.clone()
            } else {
                key.to_owned()
            };
            if !seen_attrs.insert(dedup_key) {
                continue;
            }
            if key_lower == "epub:type" {
                has_epub_type = true;
            }
            if key_lower == "role" {
                has_role = true;
            }

            let val_owned: String;
            let val: &str = if el.namespace == NamespaceKind::Html && key_lower == "for" {
                let Some(references) = self.for_attribute(&el.tag, raw_v) else {
                    continue;
                };
                val_owned = references;
                &val_owned
            } else if el.namespace == NamespaceKind::Html
                && el.tag == "img"
                && key_lower == "src"
                && strip_ascii_prefix_ci(raw_v.trim(), "data:").is_some()
            {
                if let Some(rewritten) = self.images.insert_data_uri(raw_v.trim()) {
                    val_owned = rewritten;
                    &val_owned
                } else {
                    continue;
                }
            } else if el.namespace == NamespaceKind::Svg
                && matches!(key_lower.as_str(), "href" | "xlink:href")
            {
                let trimmed = raw_v.trim();
                if strip_ascii_prefix_ci(trimmed, "data:").is_some() {
                    if let Some(rewritten) = self.images.insert_data_uri(trimmed) {
                        val_owned = rewritten;
                        &val_owned
                    } else {
                        continue;
                    }
                } else if is_safe_svg_epub_uri(trimmed) {
                    trimmed
                } else {
                    continue;
                }
            } else if matches!(
                key_lower.as_str(),
                "href" | "src" | "xlink:href" | "poster" | "action" | "data" | "cite" | "longdesc"
            ) {
                let trimmed = raw_v.trim();
                if !is_safe_epub_uri(trimmed) {
                    continue;
                }
                if el.namespace == NamespaceKind::Html && el.tag == "a" && key_lower == "href" {
                    val_owned =
                        rewrite_epub_href(trimmed, self.source_chapter_url, self.chapter_url_map);
                    &val_owned
                } else {
                    trimmed
                }
            } else if key_lower == "style" {
                let sanitized = super::css::sanitize_inline_style_for_epub(raw_v);
                if el.namespace == NamespaceKind::Html
                    && let Some(decl) = migrated_align_css
                {
                    merged_align_into_style = true;
                    val_owned = if sanitized.is_empty() {
                        decl.to_owned()
                    } else {
                        format!("{decl}; {sanitized}")
                    };
                    &val_owned
                } else {
                    if sanitized.is_empty() {
                        continue;
                    }
                    val_owned = sanitized;
                    &val_owned
                }
            } else {
                raw_v
            };

            out.push(' ');
            out.push_str(key);
            out.push_str("=\"");
            push_xml_escaped(val, out);
            out.push('"');
        }

        if let Some(decl) = migrated_align_css
            && !merged_align_into_style
            && seen_attrs.insert("style".to_owned())
        {
            out.push_str(" style=\"");
            out.push_str(decl);
            out.push('"');
        }

        if let Some(hid) = injected_id
            && seen_attrs.insert("id".to_owned())
        {
            out.push_str(" id=\"");
            push_xml_escaped(&hid, out);
            out.push('"');
        }

        // Inject EPUB 3 semantic attributes (`epub:type` + DPUB-ARIA `role`) for footnotes,
        // matter divisions, epigraphs, bibliographies, and table of contents.
        if el.namespace == NamespaceKind::Html && !has_epub_type {
            if el.tag == "a" && is_footnote_ref_anchor(el) {
                out.push_str(" epub:type=\"noteref\"");
                if !has_role {
                    out.push_str(" role=\"doc-noteref\"");
                }
            } else if is_footnotes_container && matches!(el.tag.as_str(), "section" | "div") {
                out.push_str(" epub:type=\"footnotes\"");
            } else if is_footnote_item(el, self.in_footnotes) {
                out.push_str(" epub:type=\"footnote\"");
                if !has_role {
                    out.push_str(" role=\"doc-footnote\"");
                }
            } else if el.tag == "section"
                && let Some(matter) = el
                    .attr("data-matter")
                    .map(|m| m.trim().to_ascii_lowercase())
            {
                let epub_matter = match matter.as_str() {
                    "front" => Some("frontmatter"),
                    "main" => Some("bodymatter"),
                    "appendix" => Some("appendix"),
                    "back" => Some("backmatter"),
                    _ => None,
                };
                if let Some(val) = epub_matter {
                    out.push_str(" epub:type=\"");
                    out.push_str(val);
                    out.push('"');
                }
            } else if el.tag == "section"
                && (el.has_class("sorane-bibliography")
                    || el.attr("role").map(str::trim) == Some("doc-bibliography"))
            {
                out.push_str(" epub:type=\"bibliography\"");
            } else if el.tag == "figure" && el.has_class("sorane-epigraph") {
                out.push_str(" epub:type=\"epigraph\"");
            } else if el.tag == "nav"
                && (el.has_class("table-of-contents")
                    || el.attr("role").map(str::trim) == Some("doc-toc"))
            {
                out.push_str(" epub:type=\"toc\"");
            }
        }

        let children = &self.dom.node(id).children;
        if is_void_html || (children.is_empty() && el.namespace != NamespaceKind::Html) {
            out.push_str("/>");
        } else {
            out.push('>');
            for &child in children {
                self.write_node(child, out, depth + 1, el.namespace);
            }
            out.push_str("</");
            out.push_str(tag_name);
            out.push('>');
        }

        self.in_footnotes = prev_in_footnotes;
    }

    fn subtree_uses_xlink_href(&self, id: NodeId, depth: usize) -> bool {
        if depth >= 64 {
            return false;
        }
        let node = self.dom.node(id);
        if let NodeKind::Element(el) = &node.kind {
            if is_forbidden_epub_element(el) {
                return false;
            }
            if el.namespace == NamespaceKind::Svg
                && el
                    .attrs
                    .iter()
                    .any(|(k, _)| k.trim().eq_ignore_ascii_case("xlink:href"))
            {
                return true;
            }
        }
        node.children
            .iter()
            .any(|&cid| self.subtree_uses_xlink_href(cid, depth + 1))
    }
}

fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// Use the same element filter for indexing ID references and emitting XHTML.
fn epub_tag_name(el: &ElementData) -> Option<&str> {
    let name = canonical_tag_name(el);
    (!is_forbidden_epub_element(el) && is_valid_xml_ncname(name)).then_some(name)
}

fn is_forbidden_epub_element(el: &ElementData) -> bool {
    let tag = el.tag.to_ascii_lowercase();
    if matches!(
        tag.as_str(),
        "script"
            | "style"
            | "iframe"
            | "object"
            | "embed"
            | "applet"
            | "frame"
            | "frameset"
            | "base"
            | "meta"
            | "link"
            | "form"
            | "input"
            | "button"
            | "textarea"
            | "select"
            | "noscript"
    ) {
        return true;
    }
    if el.namespace == NamespaceKind::Svg
        && matches!(
            tag.as_str(),
            "foreignobject"
                | "handler"
                | "animate"
                | "animatemotion"
                | "animatetransform"
                | "animatecolor"
                | "set"
                | "feimage"
        )
    {
        return true;
    }
    false
}

fn is_valid_xml_ncname(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn is_valid_epub_attr_name(name: &str, ns: NamespaceKind) -> bool {
    if name.contains(':') {
        let lower = name.to_ascii_lowercase();
        return matches!(lower.as_str(), "xml:lang" | "xml:space" | "epub:type")
            || (ns == NamespaceKind::Svg && lower == "xlink:href");
    }
    is_valid_xml_ncname(name)
}

fn is_safe_epub_uri(raw: &str) -> bool {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
        .collect();
    if compact.is_empty() || compact.starts_with('#') {
        return true;
    }
    if compact.starts_with("//") {
        return false;
    }
    let lower = compact.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return true;
    }
    // Disallow any other URI scheme (javascript:, vbscript:, data:, file:, blob:, etc.).
    let scheme_end = lower.find([':', '/', '?', '#']);
    !matches!(scheme_end, Some(idx) if lower.as_bytes()[idx] == b':')
}

fn is_safe_svg_epub_uri(raw: &str) -> bool {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
        .collect();
    if compact.is_empty() || compact.starts_with('#') {
        return true;
    }
    if compact.starts_with("//") {
        return false;
    }
    // Allow only internal fragment or relative package paths (no schemes).
    !compact.contains(':')
}

fn is_footnote_ref_anchor(el: &ElementData) -> bool {
    if el.has_class("footnote-ref")
        || el.has_class("noteref")
        || el.attr("role").map(str::trim) == Some("doc-noteref")
    {
        return true;
    }
    el.attr("href").is_some_and(|h| {
        let h = h.trim();
        h.starts_with("#fn-")
            || h.starts_with("#fn:")
            || h.starts_with("#fnref")
            || h.starts_with("#sorane-fn-")
            || h.starts_with("#sorane-en-")
    })
}

fn is_footnote_item(el: &ElementData, in_footnotes: bool) -> bool {
    let role = el.attr("role").map(str::trim);
    if el.has_class("footnote")
        || el.has_class("sidenote")
        || el.has_class("sorane-sidenote")
        || el.has_class("endnote-definition")
        || matches!(role, Some("doc-footnote" | "doc-endnote"))
    {
        return matches!(el.tag.as_str(), "aside" | "li" | "div" | "span" | "p");
    }
    if in_footnotes && matches!(el.tag.as_str(), "li" | "div" | "p") {
        return el.id.as_deref().is_some_and(|id| {
            id.starts_with("fn")
                || id.starts_with("note")
                || id.starts_with("sorane-fn-")
                || id.starts_with("sorane-en-")
        });
    }
    false
}

fn is_html_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_html_table_align_tag(tag: &str) -> bool {
    matches!(
        tag,
        "table" | "th" | "td" | "tr" | "thead" | "tbody" | "tfoot" | "col" | "colgroup"
    )
}

fn table_align_css_decl(tag: &str, raw_val: &str) -> Option<&'static str> {
    let val = raw_val.trim().to_ascii_lowercase();
    if tag == "table" {
        match val.as_str() {
            "center" => Some("margin-left: auto; margin-right: auto"),
            "left" => Some("float: left"),
            "right" => Some("float: right"),
            _ => None,
        }
    } else {
        match val.as_str() {
            "left" => Some("text-align: left"),
            "center" => Some("text-align: center"),
            "right" => Some("text-align: right"),
            "justify" => Some("text-align: justify"),
            _ => None,
        }
    }
}

fn canonical_tag_name(el: &ElementData) -> &str {
    if el.namespace != NamespaceKind::Svg {
        return &el.tag;
    }
    // Restore common mixed-case SVG element names lowercased by the HTML5 parser.
    match el.tag.as_str() {
        "lineargradient" => "linearGradient",
        "radialgradient" => "radialGradient",
        "clippath" => "clipPath",
        "foreignobject" => "foreignObject",
        "textpath" => "textPath",
        "fegaussianblur" => "feGaussianBlur",
        "fedropshadow" => "feDropShadow",
        "fecolormatrix" => "feColorMatrix",
        "fecomposite" => "feComposite",
        "feflood" => "feFlood",
        "feoffset" => "feOffset",
        "femerge" => "feMerge",
        "femergenode" => "feMergeNode",
        "feblend" => "feBlend",
        "fecomponenttransfer" => "feComponentTransfer",
        "fefunca" => "feFuncA",
        "fefuncb" => "feFuncB",
        "fefuncg" => "feFuncG",
        "fefuncr" => "feFuncR",
        "animatemotion" => "animateMotion",
        "animatetransform" => "animateTransform",
        other => other,
    }
}

/// Escape text or attribute values for strict XML 1.0 output, stripping disallowed control chars.
pub(crate) fn push_xml_escaped(raw: &str, out: &mut String) {
    crate::util::push_xml_escaped(raw, out);
}

fn rewrite_epub_href(
    raw_href: &str,
    source_chapter_url: &str,
    chapter_url_map: &BTreeMap<String, String>,
) -> String {
    if raw_href.is_empty()
        || raw_href.starts_with('#')
        || raw_href.starts_with("http://")
        || raw_href.starts_with("https://")
        || raw_href.starts_with("mailto:")
        || raw_href.starts_with("data:")
    {
        return raw_href.to_owned();
    }
    let trimmed = raw_href.strip_prefix("./").unwrap_or(raw_href);
    let (file_part, frag_part) = match trimmed.split_once('#') {
        Some((f, frag)) => (f, Some(frag)),
        None => (trimmed, None),
    };
    let resolved = resolve_relative_url(source_chapter_url, file_part);
    let target = chapter_url_map
        .get(file_part)
        .or_else(|| chapter_url_map.get(&resolved));
    if let Some(xhtml_file) = target {
        match frag_part {
            Some(frag) if !frag.is_empty() => format!("{xhtml_file}#{frag}"),
            _ => xhtml_file.clone(),
        }
    } else {
        raw_href.to_owned()
    }
}

fn resolve_relative_url(base_file: &str, rel_target: &str) -> String {
    let base = base_file.strip_prefix("./").unwrap_or(base_file);
    let mut parts: Vec<&str> = match base.rsplit_once('/') {
        Some((dir, _)) => dir
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect(),
        None => Vec::new(),
    };
    for seg in rel_target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn percent_decode_bytes_bounded(raw: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len().min(max_bytes));
    let mut i = 0;
    while i < bytes.len() {
        if out.len() >= max_bytes {
            return None;
        }
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    crate::util::fnv1a_64(bytes)
}

fn collapse_ascii_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch.is_ascii_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}
