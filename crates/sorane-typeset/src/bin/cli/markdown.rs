// SPDX-License-Identifier: MIT OR Apache-2.0

//! Markdown chapter rendering, Pandoc/VFM figure attribute enhancement, and HTML wrapping.

use std::path::Path;

use sorane_mark::{
    ChapterPublicationMeta, Heading, RenderOptions, StandaloneOptions, Theme,
    extract_chapter_publication_meta,
};

pub(crate) fn is_markdown_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

fn escape_html_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) struct RenderedChapter {
    pub(crate) html: String,
    pub(crate) raw_body_html: String,
    pub(crate) title: Option<String>,
    pub(crate) theme_css: Option<String>,
    pub(crate) chapter_meta: ChapterPublicationMeta,
    pub(crate) headings: Vec<Heading>,
}

pub(crate) fn wrap_chapter_html(
    body: &str,
    title: Option<&str>,
    lang: Option<&str>,
    ch_meta: Option<&ChapterPublicationMeta>,
) -> String {
    let lang_attr = lang
        .filter(|l| !l.trim().is_empty())
        .map(|l| format!(" lang=\"{}\"", escape_html_text(l.trim())))
        .unwrap_or_default();
    let title_tag = title
        .filter(|t| !t.trim().is_empty())
        .map(|t| format!("<title>{}</title>", escape_html_text(t.trim())))
        .unwrap_or_default();
    let mut meta_tags = String::new();
    if let Some(m) = ch_meta {
        if let Some(ref matter) = m.matter {
            meta_tags.push_str(&format!(
                "<meta name=\"sorane.matter\" content=\"{}\">",
                escape_html_text(matter)
            ));
        }
        if let Some(numbered) = m.numbered {
            meta_tags.push_str(&format!(
                "<meta name=\"sorane.numbered\" content=\"{numbered}\">"
            ));
        }
        if let Some(toc) = m.toc {
            meta_tags.push_str(&format!("<meta name=\"sorane.toc\" content=\"{toc}\">"));
        }
    }
    format!(
        "<!DOCTYPE html>\n<html{lang_attr}>\n<head><meta charset=\"utf-8\">{title_tag}{meta_tags}</head>\n<body>\n{body}\n</body>\n</html>\n"
    )
}

fn is_safe_css_dimension(val: &str) -> bool {
    let v = val.trim();
    if v.is_empty() || v.len() > 24 {
        return false;
    }
    if v.eq_ignore_ascii_case("auto") {
        return true;
    }
    let bytes = v.as_bytes();
    let mut i = 0;
    let mut saw_digit = false;
    let mut saw_dot = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            saw_digit = true;
            i += 1;
        } else if b == b'.' && !saw_dot {
            saw_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if !saw_digit {
        return false;
    }
    let unit = &v[i..];
    matches!(
        unit,
        "%" | "px" | "mm" | "cm" | "in" | "pt" | "em" | "rem" | "vw" | "vh" | ""
    )
}

fn parse_image_attr_block(raw_inner: &str) -> Option<String> {
    let mut styles = Vec::new();
    for tok in raw_inner.split_whitespace() {
        let (k, v) = tok.split_once('=')?;
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().trim_matches('"').trim_matches('\'');
        if !matches!(
            key.as_str(),
            "width" | "height" | "max-width" | "max-height"
        ) || !is_safe_css_dimension(val)
        {
            return None;
        }
        let css_val = if val.chars().all(|c| c.is_ascii_digit() || c == '.') {
            format!("{val}px")
        } else {
            val.to_owned()
        };
        styles.push(format!("{key}: {css_val}"));
    }
    if styles.is_empty() {
        None
    } else {
        Some(styles.join("; "))
    }
}

fn inject_style_into_img_tag(img_tag: &str, extra_style: &str) -> String {
    let lower = img_tag.to_ascii_lowercase();
    if let Some(pos) = lower.find("style=\"") {
        let val_start = pos + 7;
        if let Some(rel_end) = img_tag[val_start..].find('"') {
            let val_end = val_start + rel_end;
            let existing = img_tag[val_start..val_end].trim().trim_end_matches(';');
            let merged = if existing.is_empty() {
                extra_style.to_owned()
            } else {
                format!("{existing}; {extra_style}")
            };
            return format!("{}{}{}", &img_tag[..val_start], merged, &img_tag[val_end..]);
        }
    }
    if let Some(prefix) = img_tag.strip_suffix("/>") {
        format!("{prefix} style=\"{extra_style}\" />")
    } else if let Some(prefix) = img_tag.strip_suffix('>') {
        format!("{prefix} style=\"{extra_style}\">")
    } else {
        img_tag.to_owned()
    }
}

fn extract_img_alt_attr(img_tag: &str) -> Option<&str> {
    let bytes = img_tag.as_bytes();
    let lower = img_tag.to_ascii_lowercase();
    let mut search = 0;
    while let Some(rel) = lower[search..].find("alt=") {
        let pos = search + rel;
        let prev_ok = pos == 0 || bytes[pos - 1].is_ascii_whitespace();
        if prev_ok {
            let after = pos + 4;
            if let Some(&q) = bytes.get(after)
                && (q == b'"' || q == b'\'')
                && let Some(end_rel) = img_tag[after + 1..].find(q as char)
            {
                return Some(&img_tag[after + 1..after + 1 + end_rel]);
            }
        }
        search = pos + 4;
    }
    None
}

fn find_html_tag_end_cli(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, b) in s.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn escape_figcaption_alt(raw_alt: &str) -> String {
    let mut out = String::with_capacity(raw_alt.len());
    for ch in raw_alt.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Apply Pandoc/VFM `{width=...}` / `{height=...}` image attribute blocks and promote standalone
/// captioned `<p><img ... alt="..."></p>` paragraphs into `<figure><img><figcaption>...</figcaption></figure>`.
pub(crate) fn enhance_markdown_figures(html: &str) -> String {
    // Pass 1: apply trailing `{width=...}` / `{height=...}` blocks immediately after `<img ...>`.
    let mut pass1 = String::with_capacity(html.len());
    let mut cursor = 0;
    while cursor < html.len() {
        let rest = &html[cursor..];
        let next_comment = rest.find("<!--");
        let next_img = rest.find("<img ");
        match (next_comment, next_img) {
            (Some(c_rel), Some(i_rel)) if c_rel < i_rel => {
                let c_start = cursor + c_rel;
                let end = html[c_start + 4..]
                    .find("-->")
                    .map(|p| c_start + 4 + p + 3)
                    .unwrap_or(html.len());
                pass1.push_str(&html[cursor..end]);
                cursor = end;
            }
            (_, Some(rel)) => {
                let img_start = cursor + rel;
                pass1.push_str(&html[cursor..img_start]);
                let Some(gt_rel) = find_html_tag_end_cli(&html[img_start + 5..]) else {
                    pass1.push_str(&html[img_start..]);
                    break;
                };
                let img_end = img_start + 5 + gt_rel + 1;
                let img_tag = &html[img_start..img_end];
                let after = &html[img_end..];
                if let Some(rest_brace) = after.strip_prefix('{')
                    && let Some(close_rel) = rest_brace.find('}')
                    && let Some(style_str) = parse_image_attr_block(&rest_brace[..close_rel])
                {
                    pass1.push_str(&inject_style_into_img_tag(img_tag, &style_str));
                    cursor = img_end + 1 + close_rel + 1;
                } else {
                    pass1.push_str(img_tag);
                    cursor = img_end;
                }
            }
            _ => {
                pass1.push_str(rest);
                break;
            }
        }
    }

    // Pass 2: promote standalone `<p><img ... alt="NONEMPTY"></p>` into `<figure>...</figure>`.
    let mut out = String::with_capacity(pass1.len());
    let mut pos = 0;
    while let Some(rel) = pass1[pos..].find("<p>") {
        let p_start = pos + rel;
        out.push_str(&pass1[pos..p_start]);
        let inner_start = p_start + 3;
        let Some(end_rel) = pass1[inner_start..].find("</p>") else {
            out.push_str(&pass1[p_start..]);
            pos = pass1.len();
            break;
        };
        let inner_end = inner_start + end_rel;
        let inner = pass1[inner_start..inner_end].trim();
        let is_single_img = inner.starts_with("<img ")
            && inner.ends_with('>')
            && find_html_tag_end_cli(&inner[5..]).is_some_and(|gt| 5 + gt + 1 == inner.len());
        if is_single_img
            && let Some(alt) = extract_img_alt_attr(inner)
            && !alt.trim().is_empty()
        {
            out.push_str("<figure>");
            out.push_str(inner);
            out.push_str("<figcaption>");
            out.push_str(&escape_figcaption_alt(alt));
            out.push_str("</figcaption></figure>");
        } else {
            out.push_str(&pass1[p_start..inner_end + 4]);
        }
        pos = inner_end + 4;
    }
    out.push_str(&pass1[pos..]);
    out
}

pub(crate) fn render_markdown_chapter_html(
    source: &str,
    render_opts: &RenderOptions,
    theme: Option<&Theme>,
    fallback_lang: Option<&str>,
) -> Result<RenderedChapter, String> {
    let rendered = sorane_mark::Renderer::with_options(render_opts)
        .theme_opt(theme)
        .render(source)
        .map_err(|e| format!("failed to render Markdown chapter: {e}"))?;
    let meta_opts = rendered
        .document
        .metadata
        .as_ref()
        .map(StandaloneOptions::from_metadata);
    let chapter_meta = rendered
        .document
        .metadata
        .as_ref()
        .map(extract_chapter_publication_meta)
        .unwrap_or_default();
    let title = meta_opts
        .as_ref()
        .and_then(|m| m.title.clone())
        .or_else(|| rendered.document.headings.first().map(|h| h.text.clone()));
    let lang = meta_opts
        .as_ref()
        .and_then(|m| m.lang.as_deref())
        .or(fallback_lang);
    let raw_body_html = rendered.document.html;
    let body_html = enhance_markdown_figures(&raw_body_html);
    let html = wrap_chapter_html(&body_html, title.as_deref(), lang, Some(&chapter_meta));
    let theme_css = rendered.stylesheet.map(|s| s.css);
    Ok(RenderedChapter {
        html,
        raw_body_html,
        title,
        theme_css,
        chapter_meta,
        headings: rendered.document.headings,
    })
}
