// SPDX-License-Identifier: MIT OR Apache-2.0

//! Chapter HTML extraction, duplicate-ID scoping, relative link rewriting, and chapter combination.

use std::collections::{BTreeMap, BTreeSet};

use crate::{dom::parse_html, pdf::PdfMetadata, util::find_html_tag_end};

use super::WebPubManifest;

use crate::util::escape_html_text as escape_html_attr;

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

pub(super) fn percent_decode_utf8(raw: &str) -> String {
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
            let raw_end = crate::util::find_ascii_ci(&body[i..], &close_pat)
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
        .and_then(super::WebPubPrepress::to_page_css)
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
