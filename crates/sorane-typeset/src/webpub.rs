// SPDX-License-Identifier: MIT OR Apache-2.0

//! Multi-chapter W3C / Vivliostyle Web Publication Manifest (`publication.json`) concatenation.
//!
//! Combines multiple chapter HTML files listed in `readingOrder` together with shared CSS
//! resources into a single unified [`FragmentTree`] and PDF with continuous page numbering,
//! cross-chapter anchors, unified outlines, and per-chapter named pages.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    TypesetError,
    css::parse_stylesheet,
    dom::parse_html,
    font::FontBundle,
    layout::{FragmentTree, paginate_document},
    pdf::{PdfMetadata, PdfOptions, PrepressOptions, render_pdf_with_prepress},
    prepare_document,
};

/// Maximum file size (bytes) accepted when inlining local images into HTML.
pub const MAX_LOCAL_IMAGE_BYTES: usize = 16 * 1024 * 1024;

const MAX_CSS_IMPORT_DEPTH: usize = 8;

fn deserialize_rel<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RelField {
        Null,
        One(String),
        Many(Vec<String>),
    }

    match Option::<RelField>::deserialize(deserializer)? {
        None | Some(RelField::Null) => Ok(Vec::new()),
        Some(RelField::One(s)) => Ok(vec![s]),
        Some(RelField::Many(v)) => Ok(v),
    }
}

/// Link entry inside a W3C / Vivliostyle Web Publication Manifest (`publication.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPubLink {
    /// Relative resource or chapter URL.
    pub url: String,
    /// Optional display title (`name` in W3C WebPub / Schema.org).
    #[serde(default)]
    pub name: Option<String>,
    /// Optional link relation(s), normalized from either a JSON string or string array.
    #[serde(default, deserialize_with = "deserialize_rel")]
    pub rel: Vec<String>,
    /// Optional page break hint before this chapter (`"recto"`, `"verso"`, `"page"`, `"auto"`).
    #[serde(default, rename = "pageBreakBefore")]
    pub page_break_before: Option<String>,
}

/// Optional `"sorane:prepress"` metadata block emitted by `sorane-mark` in `publication.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebPubPrepress {
    /// CSS `@page` bleed width (e.g. `"3mm"`, `"8.5pt"`).
    pub bleed: Option<String>,
    /// CSS `@page` printer marks (`"none"`, `"crop"`, `"cross"`, `"crop cross"`, `"cross crop"`).
    pub marks: Option<String>,
    /// Print mark geometry style (`"western"` or `"japanese"`).
    pub marks_style: Option<String>,
    /// Sheetfed imposition mode (`"none"`, `"spread"`, `"booklet"`).
    pub imposition: Option<String>,
    /// Physical binding side (`"left"` or `"right"`).
    pub binding: Option<String>,
    /// Pages per signature for booklet imposition (折り丁).
    pub signature_pages: Option<u16>,
    /// Emit stepped spine collation marks (背丁).
    #[serde(default)]
    pub collation_marks: bool,
    /// Emit print color bars.
    #[serde(default)]
    pub color_bars: bool,
    /// Emit page info slug outside `/BleedBox`.
    #[serde(default)]
    pub page_info: bool,
    /// Target PDF conformance standard (`"pdfa-2b"`, `"pdfx-4"`, etc.).
    pub pdf_standard: Option<String>,
    /// Path or identifier of CMYK ICC OutputIntent profile.
    pub cmyk_profile: Option<String>,
    /// OutputIntent condition identifier string.
    pub output_intent_name: Option<String>,
    /// Convert sRGB paints to CMYK via the ICC CMM.
    #[serde(default)]
    pub convert_rgb_to_cmyk: bool,
    /// Optional override for automatic K100% black text overprint.
    #[serde(default)]
    pub overprint_black_text: Option<bool>,
}

fn sanitize_manifest_bleed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 24 {
        return None;
    }
    if trimmed == "0" {
        return Some("0".to_owned());
    }
    let unit_start = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .filter(|&idx| idx > 0)?;
    let (num, unit) = trimmed.split_at(unit_start);
    if num.starts_with('.') || num.ends_with('.') || num.matches('.').count() > 1 {
        return None;
    }
    let norm_unit = if unit.eq_ignore_ascii_case("q") {
        "Q"
    } else {
        match unit.to_ascii_lowercase().as_str() {
            "mm" => "mm",
            "cm" => "cm",
            "in" => "in",
            "pt" => "pt",
            "pc" => "pc",
            "px" => "px",
            _ => return None,
        }
    };
    Some(format!("{num}{norm_unit}"))
}

fn sanitize_manifest_marks(raw: &str) -> Option<String> {
    let normalized = raw
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    match normalized.as_str() {
        "none" | "crop" | "cross" | "crop cross" | "cross crop" => Some(normalized),
        _ => None,
    }
}

impl WebPubPrepress {
    /// Emit a strictly sanitized default `@page { bleed: ...; marks: ...; }` stylesheet snippet.
    pub fn to_page_css(&self) -> Option<String> {
        let mut decls = Vec::new();
        if let Some(bleed) = self.bleed.as_deref().and_then(sanitize_manifest_bleed) {
            decls.push(format!("bleed: {bleed};"));
        }
        if let Some(marks) = self.marks.as_deref().and_then(sanitize_manifest_marks) {
            decls.push(format!("marks: {marks};"));
        }
        (!decls.is_empty()).then(|| format!("@page {{ {} }}\n", decls.join(" ")))
    }

    /// Apply manifest prepress defaults onto `prepress` and `pdf_options` without overriding
    /// explicit caller/CLI settings.
    pub fn apply_defaults(&self, prepress: &mut PrepressOptions, pdf_options: &mut PdfOptions) {
        if prepress.marks_style.is_none()
            && let Some(raw) = self.marks_style.as_deref()
        {
            prepress.marks_style = match raw.trim().to_ascii_lowercase().as_str() {
                "western" => Some(crate::style::MarkStyle::Western),
                "japanese" => Some(crate::style::MarkStyle::Japanese),
                _ => None,
            };
        }
        if prepress.imposition.is_none()
            && let Some(raw) = self.imposition.as_deref()
        {
            let mode = match raw.trim().to_ascii_lowercase().as_str() {
                "spread" => Some(crate::layout::ImpositionMode::Spread),
                "booklet" => Some(crate::layout::ImpositionMode::Booklet),
                _ => None,
            };
            if let Some(mode) = mode {
                let binding = match self
                    .binding
                    .as_deref()
                    .map(str::trim)
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("right") => crate::layout::BindingSide::Right,
                    _ => crate::layout::BindingSide::Left,
                };
                let mut imp = crate::layout::ImpositionOptions::new(mode)
                    .with_binding(binding)
                    .with_collation_marks(self.collation_marks);
                if let Some(sig) = self.signature_pages
                    && sig >= 4
                {
                    imp = imp.with_signature_pages(usize::from(sig));
                }
                prepress.imposition = Some(imp);
            }
        }
        prepress.color_bars |= self.color_bars;
        prepress.page_info |= self.page_info;
        prepress.convert_rgb_to_cmyk |= self.convert_rgb_to_cmyk;
        if let Some(v) = self.overprint_black_text
            && prepress.overprint_black_text
        {
            prepress.overprint_black_text = v;
        }
        if pdf_options.standard == crate::pdf::PdfStandard::Default
            && let Some(raw) = self.pdf_standard.as_deref()
        {
            pdf_options.standard = match raw.trim().to_ascii_lowercase().as_str() {
                "pdfa-2b" | "pdf/a-2b" => crate::pdf::PdfStandard::PdfA2b,
                "pdfa-3b" | "pdf/a-3b" => crate::pdf::PdfStandard::PdfA3b,
                "pdfa-4" | "pdf/a-4" => crate::pdf::PdfStandard::PdfA4,
                "pdfx-4" | "pdf/x-4" => crate::pdf::PdfStandard::PdfX4,
                "pdfx-6" | "pdf/x-6" => crate::pdf::PdfStandard::PdfX6,
                "pdfua-1" | "pdf/ua-1" => crate::pdf::PdfStandard::PdfUa1,
                _ => crate::pdf::PdfStandard::Default,
            };
        }
        if pdf_options.output_intent_name.is_none() && self.output_intent_name.is_some() {
            pdf_options.output_intent_name = self.output_intent_name.clone();
        }
    }
}

/// Parsed W3C / Vivliostyle Web Publication Manifest (`publication.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPubManifest {
    /// Publication title (`name`).
    #[serde(default)]
    pub name: Option<String>,
    /// BCP 47 language tag (`inLanguage`).
    #[serde(default, rename = "inLanguage")]
    pub in_language: Option<String>,
    /// Reading progression (`"ltr"` or `"rtl"`, `readingProgression`).
    #[serde(default, rename = "readingProgression")]
    pub reading_progression: Option<String>,
    /// Ordered chapter spine (`readingOrder`).
    #[serde(default, rename = "readingOrder")]
    pub reading_order: Vec<WebPubLink>,
    /// Shared auxiliary resources such as CSS stylesheets (`resources`).
    #[serde(default)]
    pub resources: Vec<WebPubLink>,
    /// Optional `sorane-mark` prepress metadata (`sorane:prepress`).
    #[serde(
        default,
        rename = "sorane:prepress",
        skip_serializing_if = "Option::is_none"
    )]
    pub prepress: Option<WebPubPrepress>,
}

/// Parse a `publication.json` Web Publication Manifest string into a [`WebPubManifest`].
pub fn parse_webpub_manifest(json_str: &str) -> Result<WebPubManifest, TypesetError> {
    serde_json::from_str(json_str)
        .map_err(|e| TypesetError::WebPub(format!("failed to parse publication.json: {e}")))
}

fn escape_html_attr(raw: &str) -> String {
    crate::util::escape_html_text(raw)
}

fn extract_body_inner_html(html: &str) -> &str {
    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut content_start = None;
    while i < bytes.len() {
        let Some(lt_rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        let lt = i + lt_rel;
        if html[lt..].starts_with("<!--") {
            let end = html[lt + 4..]
                .find("-->")
                .map(|p| lt + 4 + p + 3)
                .unwrap_or(bytes.len());
            i = end;
            continue;
        }
        if bytes[lt..]
            .get(..5)
            .is_some_and(|head| head.eq_ignore_ascii_case(b"<body"))
            && matches!(
                bytes.get(lt + 5).copied(),
                Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
            )
        {
            let Some(gt_rel) = find_html_tag_end(&html[lt + 5..]) else {
                return html;
            };
            content_start = Some(lt + 5 + gt_rel + 1);
            break;
        }
        i = lt + 1;
    }
    let Some(content_start) = content_start else {
        return html;
    };
    let lower_tail = html[content_start..].to_ascii_lowercase();
    let content_end = lower_tail
        .rfind("</body>")
        .map(|rel| content_start + rel)
        .unwrap_or(html.len());
    &html[content_start..content_end]
}

fn percent_decode_utf8(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[derive(Default)]
struct ChapterMeta {
    matter: Option<String>,
    numbered: Option<String>,
    toc: Option<String>,
}

fn sanitize_matter(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "front" => Some("front".to_owned()),
        "main" => Some("main".to_owned()),
        "appendix" => Some("appendix".to_owned()),
        "back" => Some("back".to_owned()),
        _ => None,
    }
}

fn sanitize_bool_str(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Some("true".to_owned()),
        "false" => Some("false".to_owned()),
        _ => None,
    }
}

fn extract_chapter_meta(dom: &crate::dom::Dom) -> ChapterMeta {
    let mut meta = ChapterMeta::default();
    for node in &dom.nodes {
        let crate::dom::NodeKind::Element(ref el) = node.kind else {
            continue;
        };
        if el.tag == "meta"
            && let (Some(name), Some(content)) = (el.attr("name"), el.attr("content"))
        {
            match name.trim().to_ascii_lowercase().as_str() {
                "sorane.matter" if meta.matter.is_none() => meta.matter = sanitize_matter(content),
                "sorane.numbered" if meta.numbered.is_none() => {
                    meta.numbered = sanitize_bool_str(content);
                }
                "sorane.toc" if meta.toc.is_none() => meta.toc = sanitize_bool_str(content),
                _ => {}
            }
        }
    }
    if let Some(body_id) = dom.body_element() {
        if meta.matter.is_none()
            && let Some(raw) = dom.attr(body_id, "data-matter")
        {
            meta.matter = sanitize_matter(raw);
        }
        if meta.numbered.is_none()
            && let Some(raw) = dom.attr(body_id, "data-numbered")
        {
            meta.numbered = sanitize_bool_str(raw);
        }
        if meta.toc.is_none()
            && let Some(raw) = dom.attr(body_id, "data-toc")
        {
            meta.toc = sanitize_bool_str(raw);
        }
    }
    meta
}

fn collect_chapter_ids(dom: &crate::dom::Dom) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for node in &dom.nodes {
        if let crate::dom::NodeKind::Element(ref el) = node.kind
            && let Some(id) = el.attr("id")
        {
            let trimmed = id.trim();
            if !trimmed.is_empty() {
                ids.insert(trimmed.to_owned());
            }
        }
    }
    ids
}

fn scoped_dup_id(chapter_idx: usize, id: &str) -> String {
    format!("wp-c{chapter_idx}-{id}")
}

fn find_start_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let tail = std::str::from_utf8(bytes.get(start + 1..)?).ok()?;
    crate::util::find_html_tag_end(tail).map(|rel| start + 1 + rel + 1)
}

fn rewrite_start_tag_attrs(
    tag_src: &str,
    chapter_idx: usize,
    chapter_url: &str,
    url_to_chapter_idx: &BTreeMap<String, usize>,
    chapter_ids: &[BTreeSet<String>],
    duplicated_ids: &BTreeSet<String>,
) -> String {
    let bytes = tag_src.as_bytes();
    let mut out = String::with_capacity(tag_src.len());
    let mut i = 0;

    // Copy `<tagName`.
    if bytes.first() != Some(&b'<') {
        return tag_src.to_owned();
    }
    out.push('<');
    i += 1;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':')
    {
        out.push(bytes[i] as char);
        i += 1;
    }

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'>' || b == b'/' {
            out.push_str(&tag_src[i..]);
            break;
        }
        if b.is_ascii_whitespace() {
            out.push(b as char);
            i += 1;
            continue;
        }
        // Attribute name.
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        let attr_name = &tag_src[name_start..i];
        out.push_str(attr_name);

        let ws_start = i;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            out.push_str(&tag_src[ws_start..i]);
            continue;
        }
        out.push_str(&tag_src[ws_start..i]);
        out.push('=');
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            out.push(bytes[i] as char);
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote_byte = bytes[i];
        if quote_byte == b'"' || quote_byte == b'\'' {
            let quote = quote_byte as char;
            out.push(quote);
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote_byte {
                i += 1;
            }
            let raw_val = &tag_src[val_start..i];
            let rewritten = if attr_name.eq_ignore_ascii_case("href") {
                rewrite_single_href_scoped(
                    raw_val,
                    chapter_idx,
                    chapter_url,
                    url_to_chapter_idx,
                    chapter_ids,
                    duplicated_ids,
                )
            } else if attr_name.eq_ignore_ascii_case("id")
                && !duplicated_ids.is_empty()
                && duplicated_ids.contains(raw_val.trim())
            {
                scoped_dup_id(chapter_idx, raw_val.trim())
            } else if attr_name.eq_ignore_ascii_case("aria-labelledby")
                && !duplicated_ids.is_empty()
            {
                let cur_ids = &chapter_ids[chapter_idx];
                raw_val
                    .split_whitespace()
                    .map(|tok| {
                        if duplicated_ids.contains(tok) && cur_ids.contains(tok) {
                            scoped_dup_id(chapter_idx, tok)
                        } else {
                            tok.to_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                raw_val.to_owned()
            };
            if rewritten == raw_val {
                out.push_str(raw_val);
            } else {
                out.push_str(&escape_html_attr(&rewritten));
            }
            if i < bytes.len() {
                out.push(quote);
                i += 1;
            }
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            out.push_str(&tag_src[val_start..i]);
        }
    }
    out
}

fn resolve_relative_chapter_url(chapter_url: &str, rel_target: &str) -> String {
    let base = chapter_url.strip_prefix("./").unwrap_or(chapter_url);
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

fn rewrite_chapter_html_attrs(
    body: &str,
    chapter_idx: usize,
    chapter_url: &str,
    url_to_chapter_idx: &BTreeMap<String, usize>,
    chapter_ids: &[BTreeSet<String>],
    duplicated_ids: &BTreeSet<String>,
) -> String {
    if (url_to_chapter_idx.is_empty() && duplicated_ids.is_empty())
        || (duplicated_ids.is_empty() && !body.contains("href=") && !body.contains("HREF="))
    {
        return body.to_owned();
    }
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut i = 0;

    while i < bytes.len() {
        let Some(lt_rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            out.push_str(&body[i..]);
            break;
        };
        let lt = i + lt_rel;
        out.push_str(&body[i..lt]);
        let rest = &body[lt..];

        // Skip HTML comments verbatim.
        if rest.starts_with("<!--") {
            let end = rest.find("-->").map(|p| lt + p + 3).unwrap_or(body.len());
            out.push_str(&body[lt..end]);
            i = end;
            continue;
        }

        // Only inspect start tags (`<alpha...`).
        let Some(&next) = bytes.get(lt + 1) else {
            out.push_str(rest);
            break;
        };
        if !next.is_ascii_alphabetic() {
            out.push('<');
            i = lt + 1;
            continue;
        }
        let Some(tag_end) = find_start_tag_end(bytes, lt) else {
            out.push_str(rest);
            break;
        };
        let tag_src = &body[lt..tag_end];
        let name_end = tag_src[1..]
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != ':')
            .map(|p| 1 + p)
            .unwrap_or(tag_src.len());
        let tag_name_lower = tag_src[1..name_end].to_ascii_lowercase();

        out.push_str(&rewrite_start_tag_attrs(
            tag_src,
            chapter_idx,
            chapter_url,
            url_to_chapter_idx,
            chapter_ids,
            duplicated_ids,
        ));
        i = tag_end;

        // Skip raw text bodies (`<script>`, `<style>`, `<textarea>`).
        if matches!(tag_name_lower.as_str(), "script" | "style" | "textarea") {
            let close_pat = format!("</{tag_name_lower}");
            let raw_end = crate::css::values::find_ascii_ci(&body[i..], &close_pat)
                .map(|p| i + p)
                .unwrap_or(body.len());
            out.push_str(&body[i..raw_end]);
            i = raw_end;
        }
    }
    out
}

fn rewrite_single_href_scoped(
    raw_href: &str,
    chapter_idx: usize,
    chapter_url: &str,
    url_to_chapter_idx: &BTreeMap<String, usize>,
    chapter_ids: &[BTreeSet<String>],
    duplicated_ids: &BTreeSet<String>,
) -> String {
    if raw_href.starts_with("http://")
        || raw_href.starts_with("https://")
        || raw_href.starts_with("mailto:")
        || raw_href.starts_with("data:")
    {
        return raw_href.to_owned();
    }
    if let Some(frag) = raw_href.strip_prefix('#') {
        let decoded = percent_decode_utf8(frag);
        if duplicated_ids.contains(&decoded) && chapter_ids[chapter_idx].contains(&decoded) {
            return format!("#{}", scoped_dup_id(chapter_idx, &decoded));
        }
        return format!("#{decoded}");
    }
    let trimmed = raw_href.strip_prefix("./").unwrap_or(raw_href);
    let (file_part, frag_part) = match trimmed.split_once('#') {
        Some((f, frag)) => (f, Some(frag)),
        None => (trimmed, None),
    };
    let target_idx_opt = url_to_chapter_idx.get(file_part).copied().or_else(|| {
        let resolved = resolve_relative_chapter_url(chapter_url, file_part);
        url_to_chapter_idx.get(&resolved).copied()
    });
    if let Some(target_idx) = target_idx_opt {
        if let Some(frag) = frag_part
            && !frag.is_empty()
        {
            let decoded = percent_decode_utf8(frag);
            if duplicated_ids.contains(&decoded) && chapter_ids[target_idx].contains(&decoded) {
                return format!("#{}", scoped_dup_id(target_idx, &decoded));
            }
            return format!("#{decoded}");
        }
        return format!("#webpub-chapter-{target_idx}");
    }
    raw_href.to_owned()
}

fn push_unique_css(out: &mut Vec<String>, css: &str) {
    let trimmed = css.trim();
    if trimmed.is_empty() {
        return;
    }
    if !out.iter().any(|existing| existing.trim() == trimmed) {
        out.push(trimmed.to_owned());
    }
}

/// Pure in-memory, WASM-compatible chapter concatenation returning `(combined_html, merged_css)`.
///
/// Each chapter is wrapped in `<section class="sorane-webpub-chapter" id="webpub-chapter-{idx}">`
/// with `style="break-before: page;"` starting from chapter `1`. Deduplicated chapter `<style>`
/// blocks follow `resource_css`. Cross-chapter `href` links targeting entries in `chapters` are
/// rewritten to internal `#fragment` or `#webpub-chapter-{idx}` anchors. Element IDs duplicated
/// across multiple chapters are scoped per chapter (`wp-c{idx}-{id}`), and chapter matter metadata
/// (`sorane.matter`, `sorane.numbered`, `sorane.toc` / `body[data-*]`) is propagated to the
/// section wrapper.
pub fn combine_webpub_chapters(
    manifest: &WebPubManifest,
    chapters: &[(String, String)],
    resource_css: &[&str],
) -> (String, Vec<String>) {
    let mut url_to_chapter_idx: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, (url, _)) in chapters.iter().enumerate() {
        let normalized = url.strip_prefix("./").unwrap_or(url.as_str()).to_owned();
        url_to_chapter_idx.insert(normalized.clone(), idx);
        let lower = normalized.to_ascii_lowercase();
        if let Some(stem_len) = lower
            .strip_suffix(".markdown")
            .or_else(|| lower.strip_suffix(".md"))
            .map(str::len)
        {
            url_to_chapter_idx
                .entry(format!("{}.html", &normalized[..stem_len]))
                .or_insert(idx);
        } else if let Some(stem_len) = lower
            .strip_suffix(".html")
            .or_else(|| lower.strip_suffix(".htm"))
            .map(str::len)
        {
            url_to_chapter_idx
                .entry(format!("{}.md", &normalized[..stem_len]))
                .or_insert(idx);
        }
    }

    let parsed_chapters: Vec<crate::dom::Dom> =
        chapters.iter().map(|(_, html)| parse_html(html)).collect();
    let chapter_ids: Vec<BTreeSet<String>> =
        parsed_chapters.iter().map(collect_chapter_ids).collect();
    let mut id_chapter_counts: BTreeMap<String, usize> = BTreeMap::new();
    for ids in &chapter_ids {
        for id in ids {
            *id_chapter_counts.entry(id.clone()).or_insert(0) += 1;
        }
    }
    let duplicated_ids: BTreeSet<String> = id_chapter_counts
        .into_iter()
        .filter(|&(_, count)| count >= 2)
        .map(|(id, _)| id)
        .collect();

    let mut merged_css: Vec<String> = Vec::new();
    if let Some(page_css) = manifest
        .prepress
        .as_ref()
        .and_then(WebPubPrepress::to_page_css)
    {
        push_unique_css(&mut merged_css, &page_css);
    }
    for css in resource_css {
        push_unique_css(&mut merged_css, css);
    }

    let mut first_lang: Option<String> = None;
    let mut chapter_meta = PdfMetadata::default();
    let mut prev_matter: Option<String> = None;
    let mut sections_html = String::new();
    for (idx, ((url, html), parsed)) in chapters.iter().zip(parsed_chapters.iter()).enumerate() {
        if first_lang.is_none() {
            first_lang = parsed.lang().map(str::to_owned);
        }
        chapter_meta = chapter_meta.with_fallback(&PdfMetadata::from_dom(parsed));
        for css_text in parsed.extract_style_texts() {
            push_unique_css(&mut merged_css, &css_text);
        }
        let body = extract_body_inner_html(html);
        let rewritten = rewrite_chapter_html_attrs(
            body,
            idx,
            url,
            &url_to_chapter_idx,
            &chapter_ids,
            &duplicated_ids,
        );
        let escaped_url = escape_html_attr(url);
        let title_attr = parsed
            .title()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| {
                manifest
                    .reading_order
                    .get(idx)
                    .and_then(|l| l.name.clone())
                    .filter(|t| !t.trim().is_empty())
            })
            .map(|t| format!(" data-chapter-title=\"{}\"", escape_html_attr(t.trim())))
            .unwrap_or_default();
        let meta = extract_chapter_meta(parsed);
        let mut meta_attrs = String::new();
        if let Some(ref matter) = meta.matter {
            meta_attrs.push_str(&format!(" data-matter=\"{matter}\""));
            if prev_matter.as_deref() != Some(matter.as_str()) {
                meta_attrs.push_str(&format!(" data-matter-start=\"{matter}\""));
                prev_matter = Some(matter.clone());
            }
        }
        if let Some(ref numbered) = meta.numbered {
            meta_attrs.push_str(&format!(" data-numbered=\"{numbered}\""));
        }
        if let Some(ref toc) = meta.toc {
            meta_attrs.push_str(&format!(" data-toc=\"{toc}\""));
        }
        let break_hint = manifest
            .reading_order
            .get(idx)
            .and_then(|l| l.page_break_before.as_deref())
            .map(|s| s.trim().to_ascii_lowercase());
        let break_attr = match break_hint.as_deref() {
            Some("recto" | "right") => " style=\"break-before: right;\"",
            Some("verso" | "left") => " style=\"break-before: left;\"",
            Some("page" | "always") => " style=\"break-before: page;\"",
            Some("auto" | "none") => "",
            _ if idx > 0 => " style=\"break-before: page;\"",
            _ => "",
        };
        sections_html.push_str(&format!(
            "<section class=\"sorane-webpub-chapter\" id=\"webpub-chapter-{idx}\" data-chapter-url=\"{escaped_url}\"{title_attr}{meta_attrs}{break_attr}>\n{rewritten}\n</section>\n"
        ));
    }

    if manifest
        .reading_progression
        .as_deref()
        .is_some_and(|p| p.eq_ignore_ascii_case("rtl"))
        && !merged_css
            .iter()
            .any(|c| c.to_ascii_lowercase().contains("writing-mode"))
    {
        merged_css.push("html { writing-mode: vertical-rl; }".to_owned());
    }

    let lang = manifest
        .in_language
        .as_deref()
        .or(first_lang.as_deref())
        .filter(|l| !l.trim().is_empty());
    let lang_attr = match lang {
        Some(l) => format!(" lang=\"{}\"", escape_html_attr(l)),
        None => String::new(),
    };
    let title_tag = manifest
        .name
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .map(|t| format!("<title>{}</title>", escape_html_attr(t)))
        .unwrap_or_default();
    let mut meta_tags = String::new();
    if !chapter_meta.authors.is_empty() {
        meta_tags.push_str(&format!(
            "<meta name=\"author\" content=\"{}\">",
            escape_html_attr(&chapter_meta.authors.join(", "))
        ));
    }
    if let Some(ref subject) = chapter_meta.subject {
        meta_tags.push_str(&format!(
            "<meta name=\"description\" content=\"{}\">",
            escape_html_attr(subject)
        ));
    }
    if !chapter_meta.keywords.is_empty() {
        meta_tags.push_str(&format!(
            "<meta name=\"keywords\" content=\"{}\">",
            escape_html_attr(&chapter_meta.keywords.join(", "))
        ));
    }
    if let Some(ref creator) = chapter_meta.creator {
        meta_tags.push_str(&format!(
            "<meta name=\"creator\" content=\"{}\">",
            escape_html_attr(creator)
        ));
    }

    let combined_html = format!(
        "<!DOCTYPE html>\n<html{lang_attr}>\n<head><meta charset=\"utf-8\">{title_tag}{meta_tags}</head>\n<body>\n{sections_html}</body>\n</html>\n"
    );
    (combined_html, merged_css)
}

/// Concatenate in-memory WebPub chapters and render them into a single unified PDF.
pub fn render_webpub_chapters_to_pdf(
    manifest: &WebPubManifest,
    chapters: &[(String, String)],
    resource_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_chapters_to_pdf_with_metadata(
        manifest,
        chapters,
        resource_css,
        fonts,
        pdf_options,
        &PdfMetadata::default(),
    )
}

/// Concatenate in-memory WebPub chapters and render them into a single unified PDF with
/// explicit [`PdfMetadata`] (including PDF/A-3 embedded attachments, falling back to chapter
/// `<meta>` tags for unset metadata fields).
pub fn render_webpub_chapters_to_pdf_with_metadata(
    manifest: &WebPubManifest,
    chapters: &[(String, String)],
    resource_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_chapters_to_pdf_with_prepress(
        manifest,
        chapters,
        resource_css,
        fonts,
        pdf_options,
        metadata,
        &PrepressOptions::default(),
    )
}

/// Concatenate in-memory WebPub chapters and render them into a single unified PDF with
/// explicit [`PdfMetadata`] and commercial offset [`PrepressOptions`] (Japanese double tonbo,
/// color bars, page info slug, overprint/OCG layers, sheetfed imposition, and strict preflight).
pub fn render_webpub_chapters_to_pdf_with_prepress(
    manifest: &WebPubManifest,
    chapters: &[(String, String)],
    resource_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    if chapters.is_empty() {
        return Err(TypesetError::WebPub(
            "publication readingOrder contains no chapters".to_owned(),
        ));
    }
    let (combined_html, merged_css) = combine_webpub_chapters(manifest, chapters, resource_css);
    let css_refs: Vec<&str> = merged_css.iter().map(String::as_str).collect();
    let doc = prepare_document(&combined_html, &css_refs);
    let effective_fonts = fonts.effective_for_stylesheet(&doc.stylesheet);
    let tree = paginate_document(&doc, &effective_fonts)?;

    let mut effective_opts = pdf_options.clone();
    let mut effective_prepress = prepress.clone();
    if let Some(ref manifest_prepress) = manifest.prepress {
        manifest_prepress.apply_defaults(&mut effective_prepress, &mut effective_opts);
    }
    if effective_opts.title.is_none() {
        effective_opts.title = manifest.name.clone();
    }
    if effective_opts.lang.is_none() {
        effective_opts.lang = manifest.in_language.clone().or_else(|| doc.lang.clone());
    }
    let effective_meta = metadata
        .clone()
        .with_fallback(&PdfMetadata::from_dom(&doc.dom));
    let pdf_bytes = render_pdf_with_prepress(
        &tree,
        &effective_fonts,
        &effective_opts,
        &effective_meta,
        &effective_prepress,
    )?;
    Ok((tree, pdf_bytes))
}

fn validate_relative_resource_url(url: &str) -> Result<&Path, TypesetError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(TypesetError::WebPub("empty resource URL".to_owned()));
    }
    let rel = trimmed.strip_prefix("./").unwrap_or(trimmed);
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err(TypesetError::WebPub(format!(
            "resource URL must be relative: {url}"
        )));
    }
    for comp in p.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(TypesetError::WebPub(format!(
                "resource URL contains disallowed path traversal: {url}"
            )));
        }
    }
    Ok(p)
}

fn resolve_contained_file(
    canon_dir: &Path,
    dir: &Path,
    url: &str,
    label: &str,
) -> Result<std::path::PathBuf, TypesetError> {
    let rel = validate_relative_resource_url(url)?;
    let candidate = dir.join(rel);
    let canon = std::fs::canonicalize(&candidate).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve {label} {}: {e}",
            candidate.display()
        ))
    })?;
    if !canon.starts_with(canon_dir) {
        return Err(TypesetError::WebPub(format!(
            "{label} escapes publication directory via symlink: {url}"
        )));
    }
    if !canon.is_file() {
        return Err(TypesetError::WebPub(format!(
            "{label} is not a regular file: {url}"
        )));
    }
    Ok(canon)
}

fn image_mime_for_path(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("svg") => Some("image/svg+xml"),
        _ => None,
    }
}

/// Maximum total decoded bytes of local images inlined across a single HTML document (64 MiB).
pub const MAX_TOTAL_LOCAL_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum size in bytes for a single WebPub text resource (manifest, CSS, or chapter: 32 MiB).
pub(crate) const MAX_WEBPUB_TEXT_BYTES: usize = 32 * 1024 * 1024;
/// Maximum cumulative chapter text bytes across a single WebPub publication (128 MiB).
pub(crate) const MAX_WEBPUB_TOTAL_TEXT_BYTES: usize = 128 * 1024 * 1024;
/// Maximum number of chapters accepted in a single WebPub manifest.
pub(crate) const MAX_WEBPUB_CHAPTERS: usize = 2048;
/// Maximum number of resources accepted in a single WebPub manifest.
pub(crate) const MAX_WEBPUB_RESOURCES: usize = 2048;

pub(crate) fn read_bounded_bytes(path: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    file.take(limit).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file exceeds {max_bytes} byte limit"),
        ));
    }
    Ok(buf)
}

pub(crate) fn read_bounded_string(path: &Path, max_bytes: usize) -> std::io::Result<String> {
    let bytes = read_bounded_bytes(path, max_bytes)?;
    String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Safely inline relative local `<img src="...">` assets as base64 `data:` URIs.
///
/// Enforces `canonicalize`-based containment under `canon_root`, skips external/data URIs and
/// HTML comments, ignores non-image extensions, caches repeated canonical paths, and caps each
/// asset at [`MAX_LOCAL_IMAGE_BYTES`] and total inlined payload at [`MAX_TOTAL_LOCAL_IMAGE_BYTES`].
pub fn inline_local_images_in_html(html: &str, base_dir: &Path, canon_root: &Path) -> String {
    let lower = html.to_ascii_lowercase();
    let has_img = lower.contains("<img");
    let has_style_url = lower.contains("<style") && lower.contains("url(");
    if !has_img && !has_style_url {
        return html.to_owned();
    }
    let Ok(eff_root) = std::fs::canonicalize(canon_root) else {
        return html.to_owned();
    };

    let mut cache: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();
    let mut total_bytes = 0usize;
    let mut out = String::with_capacity(html.len());

    if has_img {
        let bytes = html.as_bytes();
        let mut cursor = 0usize;

        while cursor < bytes.len() {
            let Some(lt_rel) = bytes[cursor..].iter().position(|&b| b == b'<') else {
                out.push_str(&html[cursor..]);
                break;
            };
            let lt = cursor + lt_rel;
            out.push_str(&html[cursor..lt]);
            if html[lt..].starts_with("<!--") {
                let end = html[lt + 4..]
                    .find("-->")
                    .map(|p| lt + 4 + p + 3)
                    .unwrap_or(bytes.len());
                out.push_str(&html[lt..end]);
                cursor = end;
                continue;
            }
            if !bytes.get(lt + 1).is_some_and(u8::is_ascii_alphabetic) {
                out.push('<');
                cursor = lt + 1;
                continue;
            }
            let name_start = lt + 1;
            let mut name_end = name_start;
            while name_end < bytes.len()
                && (bytes[name_end].is_ascii_alphanumeric()
                    || bytes[name_end] == b'-'
                    || bytes[name_end] == b':')
            {
                name_end += 1;
            }
            let tag_name = &html[name_start..name_end];
            let Some(tag_end_rel) = find_html_tag_end(&html[name_end..]) else {
                out.push_str(&html[lt..]);
                break;
            };
            let tag_end = name_end + tag_end_rel + 1;
            if tag_name.eq_ignore_ascii_case("img") {
                let rewritten_tag = rewrite_img_src_tag(
                    &html[lt..tag_end],
                    base_dir,
                    &eff_root,
                    &mut cache,
                    &mut total_bytes,
                );
                out.push_str(&rewritten_tag);
                cursor = tag_end;
                continue;
            }
            out.push_str(&html[lt..tag_end]);
            cursor = tag_end;
            if tag_name.eq_ignore_ascii_case("script")
                || tag_name.eq_ignore_ascii_case("style")
                || tag_name.eq_ignore_ascii_case("textarea")
                || tag_name.eq_ignore_ascii_case("title")
            {
                let close_pat = format!("</{}", tag_name.to_ascii_lowercase());
                let raw_end = crate::css::values::find_ascii_ci(&html[cursor..], &close_pat)
                    .map(|p| cursor + p)
                    .unwrap_or(bytes.len());
                out.push_str(&html[cursor..raw_end]);
                cursor = raw_end;
            }
        }
    } else {
        out.push_str(html);
    }

    if !has_style_url {
        return out;
    }

    let out_bytes = out.as_bytes();
    let mut final_out = String::with_capacity(out.len());
    let mut cursor = 0usize;
    while cursor < out_bytes.len() {
        let Some(lt_rel) = out_bytes[cursor..].iter().position(|&b| b == b'<') else {
            final_out.push_str(&out[cursor..]);
            break;
        };
        let lt = cursor + lt_rel;
        final_out.push_str(&out[cursor..lt]);
        if out[lt..].starts_with("<!--") {
            let end = out[lt + 4..]
                .find("-->")
                .map(|p| lt + 4 + p + 3)
                .unwrap_or(out_bytes.len());
            final_out.push_str(&out[lt..end]);
            cursor = end;
            continue;
        }
        if out_bytes[lt..]
            .get(..6)
            .is_some_and(|head| head.eq_ignore_ascii_case(b"<style"))
            && matches!(
                out_bytes.get(lt + 6).copied(),
                Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
            )
        {
            let Some(gt_rel) = find_html_tag_end(&out[lt + 6..]) else {
                final_out.push_str(&out[lt..]);
                break;
            };
            let css_start = lt + 6 + gt_rel + 1;
            let Some(close_rel) = crate::css::values::find_ascii_ci(&out[css_start..], "</style>")
            else {
                final_out.push_str(&out[lt..]);
                break;
            };
            let css_end = css_start + close_rel;
            final_out.push_str(&out[lt..css_start]);
            final_out.push_str(&inline_local_images_in_css_with_budget(
                &out[css_start..css_end],
                base_dir,
                &eff_root,
                &mut cache,
                &mut total_bytes,
            ));
            cursor = css_end;
            continue;
        }
        final_out.push('<');
        cursor = lt + 1;
    }
    final_out
}

pub(crate) fn find_html_tag_end(s: &str) -> Option<usize> {
    crate::util::find_html_tag_end(s)
}

fn rewrite_img_src_tag(
    tag: &str,
    base_dir: &Path,
    canon_root: &Path,
    cache: &mut BTreeMap<PathBuf, Option<String>>,
    total_bytes: &mut usize,
) -> String {
    let bytes = tag.as_bytes();
    let mut i = 4usize; // skip "<img"
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' || bytes[i] == b'/' {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        let attr_name = &tag[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let (val_start, val_end, next_i) = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            let vs = i + 1;
            let mut ve = vs;
            while ve < bytes.len() && bytes[ve] != q {
                ve += 1;
            }
            (vs, ve, (ve + 1).min(bytes.len()))
        } else {
            let vs = i;
            let mut ve = vs;
            while ve < bytes.len() && !bytes[ve].is_ascii_whitespace() && bytes[ve] != b'>' {
                ve += 1;
            }
            (vs, ve, ve)
        };
        if attr_name.eq_ignore_ascii_case("src") {
            let raw_src = tag[val_start..val_end].trim();
            if let Some(data_uri) =
                load_local_image_data_uri(raw_src, base_dir, canon_root, cache, total_bytes)
            {
                let mut out = String::with_capacity(tag.len() + data_uri.len());
                out.push_str(&tag[..val_start]);
                out.push_str(&data_uri);
                out.push_str(&tag[val_end..]);
                return out;
            }
            return tag.to_owned();
        }
        i = next_i;
    }
    tag.to_owned()
}

fn load_local_image_data_uri(
    raw_src: &str,
    base_dir: &Path,
    canon_root: &Path,
    cache: &mut BTreeMap<PathBuf, Option<String>>,
    total_bytes: &mut usize,
) -> Option<String> {
    let lower = raw_src.to_ascii_lowercase();
    if raw_src.is_empty()
        || lower.starts_with("data:")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || raw_src.starts_with('#')
    {
        return None;
    }
    let no_query = raw_src.split_once('?').map(|(p, _)| p).unwrap_or(raw_src);
    let clean = no_query.split_once('#').map(|(p, _)| p).unwrap_or(no_query);
    let decoded = percent_decode_utf8(clean);
    let rel = Path::new(decoded.strip_prefix("./").unwrap_or(&decoded));
    if rel.is_absolute() {
        return None;
    }
    let candidate = base_dir.join(rel);
    let canon = std::fs::canonicalize(&candidate).ok()?;
    if !canon.starts_with(canon_root) || !canon.is_file() {
        return None;
    }
    if let Some(cached) = cache.get(&canon) {
        if let Some(uri) = cached {
            if total_bytes.saturating_add(uri.len()) > MAX_TOTAL_LOCAL_IMAGE_BYTES {
                return None;
            }
            *total_bytes = total_bytes.saturating_add(uri.len());
            return Some(uri.clone());
        }
        return None;
    }
    let mime = image_mime_for_path(&canon)?;
    let remaining = MAX_TOTAL_LOCAL_IMAGE_BYTES.saturating_sub(*total_bytes);
    let max_read = MAX_LOCAL_IMAGE_BYTES.min(remaining);
    if max_read == 0 {
        return None;
    }
    let bytes = match read_bounded_bytes(&canon, max_read) {
        Ok(b) if !b.is_empty() => b,
        _ => {
            cache.insert(canon, None);
            return None;
        }
    };
    let b64 = BASE64_STANDARD.encode(&bytes);
    let uri = format!("data:{mime};base64,{b64}");
    if total_bytes.saturating_add(uri.len()) > MAX_TOTAL_LOCAL_IMAGE_BYTES {
        cache.insert(canon, None);
        return None;
    }
    *total_bytes = total_bytes.saturating_add(uri.len());
    cache.insert(canon, Some(uri.clone()));
    Some(uri)
}

/// Safely inline relative local `url(...)` image assets inside a CSS stylesheet as base64
/// `data:` URIs.
///
/// Enforces `canonicalize`-based containment under `canon_root`, skips external/data URIs,
/// quoted CSS strings, and CSS comments, ignores non-image extensions, caches repeated canonical
/// paths, and caps each asset at [`MAX_LOCAL_IMAGE_BYTES`] and total inlined payload at
/// [`MAX_TOTAL_LOCAL_IMAGE_BYTES`].
pub fn inline_local_images_in_css(css: &str, base_dir: &Path, canon_root: &Path) -> String {
    let Ok(eff_root) = std::fs::canonicalize(canon_root) else {
        return css.to_owned();
    };
    let mut cache: BTreeMap<PathBuf, Option<String>> = BTreeMap::new();
    let mut total_bytes = 0usize;
    inline_local_images_in_css_with_budget(css, base_dir, &eff_root, &mut cache, &mut total_bytes)
}

fn inline_local_images_in_css_with_budget(
    css: &str,
    base_dir: &Path,
    eff_root: &Path,
    cache: &mut BTreeMap<PathBuf, Option<String>>,
    total_bytes: &mut usize,
) -> String {
    if crate::css::values::find_ascii_ci(css, "url(").is_none() {
        return css.to_owned();
    }

    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push_str(&css[start..i]);
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let start = i;
            let q = bytes[i];
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&css[start..i]);
            continue;
        }
        if bytes[i..]
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case(b"url("))
        {
            let prev_is_ident = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'-'
                    || bytes[i - 1] == b'_');
            if prev_is_ident {
                out.push_str(&css[i..i + 4]);
                i += 4;
                continue;
            }
            let inner_start = i + 4;
            let Some(close_rel) = find_css_url_close(&css[inner_start..]) else {
                out.push_str(&css[i..]);
                break;
            };
            let close_idx = inner_start + close_rel;
            let raw_inner = css[inner_start..close_idx].trim();
            let unquoted = raw_inner
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| {
                    raw_inner
                        .strip_prefix('\'')
                        .and_then(|s| s.strip_suffix('\''))
                })
                .unwrap_or(raw_inner)
                .trim();

            if let Some(data_uri) =
                load_local_image_data_uri(unquoted, base_dir, eff_root, cache, total_bytes)
            {
                out.push_str("url(\"");
                out.push_str(&data_uri);
                out.push_str("\")");
            } else {
                out.push_str(&css[i..=close_idx]);
            }
            i = close_idx + 1;
            continue;
        }
        let Some(ch) = css[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn find_css_url_close(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b')' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Recursively resolve local CSS `@import` rules from `css_path`, confined to `canon_root`.
pub fn resolve_css_imports_from_file(
    css_path: &Path,
    canon_root: &Path,
) -> Result<String, TypesetError> {
    let eff_root = std::fs::canonicalize(canon_root).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve CSS root {}: {e}",
            canon_root.display()
        ))
    })?;
    let canon = std::fs::canonicalize(css_path).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve CSS file {}: {e}",
            css_path.display()
        ))
    })?;
    if !canon.starts_with(&eff_root) || !canon.is_file() {
        return Err(TypesetError::WebPub(format!(
            "CSS file escapes allowed directory: {}",
            css_path.display()
        )));
    }
    let text = read_bounded_string(&canon, MAX_WEBPUB_TEXT_BYTES).map_err(|e| {
        TypesetError::WebPub(format!("failed to read CSS {}: {e}", canon.display()))
    })?;
    let mut visited = BTreeSet::new();
    visited.insert(canon.clone());
    let base_dir = canon.parent().unwrap_or(&eff_root);
    Ok(resolve_css_imports_inner(
        &text,
        base_dir,
        &eff_root,
        0,
        &mut visited,
    ))
}

/// Recursively resolve local CSS `@import` rules inside `css_text`, confined to `canon_root`.
pub fn resolve_css_imports_in_text(css_text: &str, base_dir: &Path, canon_root: &Path) -> String {
    let Ok(eff_root) = std::fs::canonicalize(canon_root) else {
        return css_text.to_owned();
    };
    let mut visited = BTreeSet::new();
    resolve_css_imports_inner(css_text, base_dir, &eff_root, 0, &mut visited)
}

fn resolve_css_imports_inner(
    css_text: &str,
    base_dir: &Path,
    canon_root: &Path,
    depth: usize,
    visited: &mut BTreeSet<PathBuf>,
) -> String {
    let inlined_self = inline_local_images_in_css(css_text, base_dir, canon_root);
    if depth >= MAX_CSS_IMPORT_DEPTH {
        return inlined_self;
    }
    let imports = parse_stylesheet(&inlined_self).imports;
    if imports.is_empty() {
        return inlined_self;
    }
    let mut expanded = String::new();
    for imp in imports {
        let lower = imp.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("data:")
        {
            continue;
        }
        let rel = Path::new(imp.strip_prefix("./").unwrap_or(&imp));
        if rel.is_absolute() {
            continue;
        }
        let Ok(canon) = std::fs::canonicalize(base_dir.join(rel)) else {
            continue;
        };
        if !canon.starts_with(canon_root)
            || !canon.is_file()
            || !canon
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("css"))
            || !visited.insert(canon.clone())
        {
            continue;
        }
        if let Ok(child_css) = read_bounded_string(&canon, MAX_WEBPUB_TEXT_BYTES) {
            let child_dir = canon.parent().unwrap_or(base_dir);
            let resolved =
                resolve_css_imports_inner(&child_css, child_dir, canon_root, depth + 1, visited);
            if expanded.len().saturating_add(resolved.len()) <= MAX_WEBPUB_TEXT_BYTES {
                expanded.push_str(&resolved);
                expanded.push('\n');
            }
        }
    }
    expanded.push_str(&inlined_self);
    expanded
}

/// Resolve a relative resource path strictly within `canon_root`, rejecting path traversal
/// and symlink escapes.
pub fn resolve_contained_file_under(
    canon_root: &Path,
    base_dir: &Path,
    rel_url: &str,
    label: &str,
) -> Result<PathBuf, TypesetError> {
    let eff_root = std::fs::canonicalize(canon_root).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve root directory {}: {e}",
            canon_root.display()
        ))
    })?;
    resolve_contained_file(&eff_root, base_dir, rel_url, label)
}

/// Load a WebPub manifest file, `base_css`, shared CSS resources, and ordered chapters,
/// applying `transform_chapter(url, path, raw_text)` to each chapter before inlining local
/// images and rendering a unified PDF.
pub fn render_webpub_manifest_file_with_transform<F>(
    manifest_path: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    render_webpub_manifest_file_with_transform_and_metadata(
        manifest_path,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        &PdfMetadata::default(),
        transform_chapter,
    )
}

/// Like [`render_webpub_manifest_file_with_transform`], but also applies explicit [`PdfMetadata`]
/// (including PDF/A-3 embedded attachments).
pub fn render_webpub_manifest_file_with_transform_and_metadata<F>(
    manifest_path: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    render_webpub_manifest_file_with_transform_and_prepress(
        manifest_path,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        &PrepressOptions::default(),
        transform_chapter,
    )
}

/// Like [`render_webpub_manifest_file_with_transform_and_metadata`], but also applies commercial
/// offset [`PrepressOptions`] (Japanese double tonbo, color bars, page info, overprint/OCG,
/// sheetfed imposition, and strict preflight).
#[allow(clippy::too_many_arguments)]
pub fn render_webpub_manifest_file_with_transform_and_prepress<F>(
    manifest_path: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    let dir = manifest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canon_dir = std::fs::canonicalize(dir).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve publication directory {}: {e}",
            dir.display()
        ))
    })?;
    let canon_manifest = std::fs::canonicalize(manifest_path).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve manifest {}: {e}",
            manifest_path.display()
        ))
    })?;
    if !canon_manifest.starts_with(&canon_dir) || !canon_manifest.is_file() {
        return Err(TypesetError::WebPub(format!(
            "manifest escapes publication directory: {}",
            manifest_path.display()
        )));
    }
    load_and_render_webpub_with_transform(
        dir,
        &canon_dir,
        &canon_manifest,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        prepress,
        transform_chapter,
    )
}

/// Load `publication.json`, `base_css`, shared CSS resources, and ordered chapters from `dir`,
/// applying `transform_chapter(url, path, raw_text)` to each chapter before inlining local
/// images and rendering a unified PDF.
pub fn render_webpub_directory_with_transform<F>(
    dir: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    render_webpub_directory_with_transform_and_metadata(
        dir,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        &PdfMetadata::default(),
        transform_chapter,
    )
}

/// Like [`render_webpub_directory_with_transform`], but also applies explicit [`PdfMetadata`]
/// (including PDF/A-3 embedded attachments).
pub fn render_webpub_directory_with_transform_and_metadata<F>(
    dir: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    render_webpub_directory_with_transform_and_prepress(
        dir,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        &PrepressOptions::default(),
        transform_chapter,
    )
}

/// Like [`render_webpub_directory_with_transform_and_metadata`], but also applies commercial
/// offset [`PrepressOptions`].
#[allow(clippy::too_many_arguments)]
pub fn render_webpub_directory_with_transform_and_prepress<F>(
    dir: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
    transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    let canon_dir = std::fs::canonicalize(dir).map_err(|e| {
        TypesetError::WebPub(format!(
            "failed to resolve publication directory {}: {e}",
            dir.display()
        ))
    })?;
    let manifest_path = resolve_contained_file(&canon_dir, dir, "publication.json", "manifest")?;
    load_and_render_webpub_with_transform(
        dir,
        &canon_dir,
        &manifest_path,
        base_css,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        prepress,
        transform_chapter,
    )
}

#[allow(clippy::too_many_arguments)]
fn load_and_render_webpub_with_transform<F>(
    dir: &Path,
    canon_dir: &Path,
    manifest_path: &Path,
    base_css: &[&str],
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
    mut transform_chapter: F,
) -> Result<(FragmentTree, Vec<u8>), TypesetError>
where
    F: FnMut(&str, &Path, &str) -> Result<String, TypesetError>,
{
    let manifest_text = read_bounded_string(manifest_path, MAX_WEBPUB_TEXT_BYTES).map_err(|e| {
        TypesetError::WebPub(format!("failed to read {}: {e}", manifest_path.display()))
    })?;
    let manifest = parse_webpub_manifest(&manifest_text)?;
    if manifest.reading_order.len() > MAX_WEBPUB_CHAPTERS {
        return Err(TypesetError::WebPub(format!(
            "publication readingOrder exceeds {MAX_WEBPUB_CHAPTERS} chapters"
        )));
    }
    if manifest.resources.len() > MAX_WEBPUB_RESOURCES {
        return Err(TypesetError::WebPub(format!(
            "publication resources exceed {MAX_WEBPUB_RESOURCES} entries"
        )));
    }

    let mut owned_css: Vec<String> = Vec::new();
    for css in base_css {
        owned_css.push(resolve_css_imports_in_text(css, dir, canon_dir));
    }
    for res in &manifest.resources {
        if !res.url.to_ascii_lowercase().ends_with(".css") {
            continue;
        }
        let css_path = resolve_contained_file(canon_dir, dir, &res.url, "CSS resource")?;
        let css_text = resolve_css_imports_from_file(&css_path, canon_dir)?;
        owned_css.push(css_text);
    }
    for css in extra_css {
        owned_css.push(resolve_css_imports_in_text(css, dir, canon_dir));
    }

    let mut chapters: Vec<(String, String)> = Vec::with_capacity(manifest.reading_order.len());
    let mut total_chapter_bytes = 0usize;
    for item in &manifest.reading_order {
        let chapter_path = resolve_contained_file(canon_dir, dir, &item.url, "chapter")?;
        let raw_text = read_bounded_string(&chapter_path, MAX_WEBPUB_TEXT_BYTES).map_err(|e| {
            TypesetError::WebPub(format!(
                "failed to read chapter {}: {e}",
                chapter_path.display()
            ))
        })?;
        total_chapter_bytes = total_chapter_bytes.saturating_add(raw_text.len());
        if total_chapter_bytes > MAX_WEBPUB_TOTAL_TEXT_BYTES {
            return Err(TypesetError::WebPub(format!(
                "publication chapters exceed {MAX_WEBPUB_TOTAL_TEXT_BYTES} byte cumulative limit"
            )));
        }
        let raw_html = transform_chapter(&item.url, &chapter_path, &raw_text)?;
        let chapter_dir = chapter_path.parent().unwrap_or(dir);
        let html = inline_local_images_in_html(&raw_html, chapter_dir, canon_dir);
        chapters.push((item.url.clone(), html));
    }

    let css_refs: Vec<&str> = owned_css.iter().map(String::as_str).collect();
    render_webpub_chapters_to_pdf_with_prepress(
        &manifest,
        &chapters,
        &css_refs,
        fonts,
        pdf_options,
        metadata,
        prepress,
    )
}

/// Load `publication.json`, shared CSS resources, and ordered HTML chapters from `dir`,
/// then paginate and render them into a single unified PDF.
pub fn render_webpub_directory_to_pdf(
    dir: &Path,
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_directory_to_pdf_with_metadata(
        dir,
        extra_css,
        fonts,
        pdf_options,
        &PdfMetadata::default(),
    )
}

/// Like [`render_webpub_directory_to_pdf`], but also applies explicit [`PdfMetadata`]
/// (including PDF/A-3 embedded attachments).
pub fn render_webpub_directory_to_pdf_with_metadata(
    dir: &Path,
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_directory_to_pdf_with_prepress(
        dir,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        &PrepressOptions::default(),
    )
}

/// Like [`render_webpub_directory_to_pdf_with_metadata`], but also applies commercial offset
/// [`PrepressOptions`].
pub fn render_webpub_directory_to_pdf_with_prepress(
    dir: &Path,
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &PrepressOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_webpub_directory_with_transform_and_prepress(
        dir,
        &[],
        extra_css,
        fonts,
        pdf_options,
        metadata,
        prepress,
        |_url, _path, raw| Ok(raw.to_owned()),
    )
}

#[cfg(all(test, unix))]
mod security_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn resolve_contained_file_rejects_symlink_escape() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("sorane-webpub-sec-{}-{unique}", std::process::id()));
        let pub_dir = base.join("pub");
        std::fs::create_dir_all(&pub_dir).unwrap();
        let outside = base.join("secret.txt");
        std::fs::write(&outside, "secret").unwrap();
        let inside = pub_dir.join("chapter1.html");
        std::fs::write(&inside, "<p>ok</p>").unwrap();
        let escape_link = pub_dir.join("escape.html");
        symlink(&outside, &escape_link).unwrap();

        let canon_dir = std::fs::canonicalize(&pub_dir).unwrap();
        assert!(resolve_contained_file(&canon_dir, &pub_dir, "chapter1.html", "chapter").is_ok());
        assert!(resolve_contained_file(&canon_dir, &pub_dir, "escape.html", "chapter").is_err());

        let _ = std::fs::remove_dir_all(&base);
    }
}
