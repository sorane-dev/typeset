// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust SVG compatibility preprocessing for Mermaid v12 `<foreignObject>` HTML
//! labels and Mermaid v13 CSS custom properties / CSS Color 5 functions.
//!
//! `usvg` ignores `<foreignObject>` nodes and does not evaluate `var(--...)` or CSS Color 5
//! expressions (`color-mix()`, relative `hsl(from ...)`, `rgb(from ...)`, `color(from ...)`).
//! This pass statically resolves them while leaving already-static SVGs untouched
//! (zero allocation).

use std::borrow::Cow;
#[cfg(feature = "svg")]
use std::sync::Arc;

mod css_vars;

/// Maximum SVG payload size accepted before parsing/rasterization (8 MiB).
pub(crate) const MAX_SVG_BYTES: usize = 8 * 1024 * 1024;

/// Returns `true` if `c` is a legal XML 1.0 character.
pub(crate) fn is_valid_xml_char(c: char) -> bool {
    matches!(
        c as u32,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

/// Resolve Mermaid v13 CSS custom properties / CSS Color 5 functions and convert HTML
/// `<foreignObject>` labels inside `svg_bytes` into standard static SVG elements.
pub(crate) fn preprocess_svg_foreign_objects(svg_bytes: &[u8]) -> Cow<'_, [u8]> {
    let Ok(svg) = std::str::from_utf8(svg_bytes) else {
        return Cow::Borrowed(svg_bytes);
    };
    let has_css_vars = css_vars::needs_css_var_resolution(svg);
    let has_fo = contains_ascii_ci(svg, "<foreignobject");
    if !has_css_vars && !has_fo {
        return Cow::Borrowed(svg_bytes);
    }

    let resolved_storage: String;
    let svg = if has_css_vars {
        resolved_storage = css_vars::resolve_svg_css_vars(svg);
        if !has_fo {
            return Cow::Owned(resolved_storage.into_bytes());
        }
        resolved_storage.as_str()
    } else {
        svg
    };

    let mut out = String::with_capacity(svg.len());
    let mut cursor = 0usize;
    let mut changed = has_css_vars;

    while cursor < svg.len() {
        let rest = &svg[cursor..];
        let Some(rel_start) = find_ascii_ci(rest, "<foreignobject") else {
            out.push_str(rest);
            break;
        };
        let abs_start = cursor + rel_start;
        out.push_str(&svg[cursor..abs_start]);

        let tag_body_start = abs_start + "<foreignobject".len();
        // Ensure tag name boundary (`<foreignObject>`, `<foreignObject ...`, `<foreignObject/>`).
        let next_byte = svg.as_bytes().get(tag_body_start).copied();
        if !matches!(next_byte, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
            out.push_str(&svg[abs_start..tag_body_start]);
            cursor = tag_body_start;
            continue;
        }

        let Some(open_end_rel) = find_tag_close(&svg[tag_body_start..]) else {
            out.push_str(&svg[abs_start..]);
            break;
        };
        let open_end = tag_body_start + open_end_rel;
        let open_attrs = &svg[tag_body_start..open_end];
        let self_closing = open_attrs.trim_end().ends_with('/');
        let attrs_clean = open_attrs
            .trim_end()
            .strip_suffix('/')
            .unwrap_or(open_attrs);

        let (inner, after_block) = if self_closing {
            ("", open_end + 1)
        } else {
            let content_start = open_end + 1;
            let Some(close_rel) = find_ascii_ci(&svg[content_start..], "</foreignobject") else {
                out.push_str(&svg[abs_start..]);
                break;
            };
            let close_start = content_start + close_rel;
            let Some(close_gt_rel) = svg[close_start..].find('>') else {
                out.push_str(&svg[abs_start..]);
                break;
            };
            (
                &svg[content_start..close_start],
                close_start + close_gt_rel + 1,
            )
        };

        changed = true;
        if let Some(replacement) = convert_foreign_object(attrs_clean, inner) {
            out.push_str(&replacement);
        }
        cursor = after_block;
    }

    if changed {
        Cow::Owned(out.into_bytes())
    } else {
        Cow::Borrowed(svg_bytes)
    }
}

fn convert_foreign_object(attrs: &str, inner_html: &str) -> Option<String> {
    let lines = extract_html_lines(inner_html);
    if lines.is_empty() {
        return None;
    }

    let x = parse_attr_f32(attrs, "x").unwrap_or(0.0);
    let y = parse_attr_f32(attrs, "y").unwrap_or(0.0);
    let width = parse_attr_f32(attrs, "width").unwrap_or(0.0).max(0.0);
    let height = parse_attr_f32(attrs, "height").unwrap_or(0.0).max(0.0);

    let style_align = extract_css_prop(inner_html, "text-align").map(|s| s.to_ascii_lowercase());
    let anchor = match style_align.as_deref() {
        Some("left" | "start") => "start",
        Some("right" | "end") => "end",
        _ => "middle",
    };
    let fill = extract_css_prop(inner_html, "color")
        .filter(|c| is_safe_svg_color(c))
        .unwrap_or("#333333");
    let explicit_fs = extract_css_prop(inner_html, "font-size")
        .and_then(parse_px_number)
        .filter(|&v| v.is_finite() && v > 0.0)
        .map(|v| v.clamp(1.0, 512.0));

    let lines = if lines.len() > 1024 {
        &lines[..1024]
    } else {
        &lines[..]
    };
    let line_count = lines.len() as f32;
    let font_size = explicit_fs.unwrap_or_else(|| {
        if height > 0.0 {
            (height / (line_count * 1.45)).clamp(8.0, 16.0)
        } else {
            14.0
        }
    });
    let line_h = font_size * 1.3;
    let total_h = line_count * line_h;

    let x_anchor = match anchor {
        "start" => x,
        "end" => x + width,
        _ => x + width * 0.5,
    };
    let first_y = if height > 0.0 {
        y + (height - total_h).max(0.0) * 0.5 + font_size * 0.85
    } else {
        y + font_size * 0.85
    };

    let mut svg_text = format!(
        "<text x=\"{x_anchor:.2}\" y=\"{first_y:.2}\" text-anchor=\"{anchor}\" font-size=\"{font_size:.2}\" fill=\"{}\" font-family=\"sans-serif\">",
        escape_xml(fill)
    );
    for (idx, line) in lines.iter().enumerate() {
        let dy = if idx == 0 { 0.0 } else { line_h };
        svg_text.push_str(&format!(
            "<tspan x=\"{x_anchor:.2}\" dy=\"{dy:.2}\">{}</tspan>",
            escape_xml(line)
        ));
    }
    svg_text.push_str("</text>");
    Some(svg_text)
}

fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    crate::css::values::find_ascii_ci(haystack, needle_lower).is_some()
}

fn find_ascii_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    crate::css::values::find_ascii_ci(haystack, needle_lower)
}

fn find_tag_close(s: &str) -> Option<usize> {
    crate::webpub::find_html_tag_end(s)
}

fn parse_attr_f32(attrs: &str, name: &str) -> Option<f32> {
    let val = extract_attr(attrs, name)?;
    parse_px_number(val)
}

fn parse_px_number(raw: &str) -> Option<f32> {
    let t = raw.trim().to_ascii_lowercase();
    let num = t
        .strip_suffix("px")
        .or_else(|| t.strip_suffix("pt"))
        .unwrap_or(&t)
        .trim();
    num.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn extract_attr<'a>(attrs: &'a str, target: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':'))
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let attr_name = &attrs[name_start..i];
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
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let vs = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let slice = &attrs[vs..i];
            if i < bytes.len() {
                i += 1;
            }
            slice
        } else {
            let vs = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            &attrs[vs..i]
        };
        if attr_name.eq_ignore_ascii_case(target) {
            return Some(val);
        }
    }
    None
}

fn extract_css_prop<'a>(html: &'a str, prop: &str) -> Option<&'a str> {
    let mut rest = html;
    while let Some(pos) = find_ascii_ci(rest, "style=") {
        let after_eq = &rest[pos + "style=".len()..];
        let trimmed = after_eq.trim_start();
        let (style_val, advance_from) = if let Some(q) = trimmed.chars().next()
            && (q == '"' || q == '\'')
        {
            let body = &trimmed[1..];
            let end = body.find(q)?;
            (&body[..end], &body[end + 1..])
        } else {
            break;
        };
        for decl in style_val.split(';') {
            if let Some((k, v)) = decl.split_once(':')
                && k.trim().eq_ignore_ascii_case(prop)
            {
                let vt = v.trim().trim_end_matches("!important").trim();
                if !vt.is_empty() {
                    return Some(vt);
                }
            }
        }
        rest = advance_from;
    }
    None
}

fn is_safe_svg_color(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.starts_with('#') {
        return lower.len() == 4 || lower.len() == 7 || lower.len() == 9;
    }
    lower.starts_with("rgb(")
        || lower.starts_with("rgba(")
        || lower.chars().all(|c| c.is_ascii_alphabetic())
}

fn extract_html_lines(html: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    let bytes = html.as_bytes();

    while i < bytes.len() {
        if bytes[i] == b'<' {
            let Some(gt_rel) = html[i..].find('>') else {
                break;
            };
            let tag_raw = &html[i + 1..i + gt_rel];
            let tag_norm = tag_raw
                .trim()
                .trim_end_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(tag_norm.as_str(), "br" | "/p" | "/div" | "/li" | "/tr") {
                let trimmed = cur.trim();
                if !trimmed.is_empty() {
                    lines.push(trimmed.to_owned());
                }
                cur.clear();
            }
            i += gt_rel + 1;
        } else {
            let next_lt = html[i..].find('<').map(|p| i + p).unwrap_or(html.len());
            let decoded = decode_html_entities(&html[i..next_lt]);
            for ch in decoded.chars() {
                if ch == '\r' || ch == '\n' {
                    if !cur.ends_with(' ') && !cur.is_empty() {
                        cur.push(' ');
                    }
                } else {
                    cur.push(ch);
                }
            }
            i = next_lt;
        }
    }
    let tail = cur.trim();
    if !tail.is_empty() {
        lines.push(tail.to_owned());
    }
    lines
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';').filter(|&p| p <= 12) else {
            out.push('&');
            rest = after;
            continue;
        };
        let entity = &after[..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
        } else {
            out.push('&');
            out.push_str(entity);
            out.push(';');
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    out
}

fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_mermaid_v13_css_vars_and_parses_in_usvg() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100" width="200" height="100" style="--_bg:var(--mermaid-mainBkg,color-mix(in srgb,#38bdf8 25%,#f0f1fe));--_st:var(--mermaid-nodeBorder,#6a6fdc);--_tx:var(--mermaid-textColor,var(--_pt));--_pt:var(--mermaid-primaryTextColor,#1f2240);--_ct:var(--mermaid-ink,color(from color(from #0f172a srgb-linear clamp(0,((0.2126*r + 0.7152*g + 0.0722*b) - 0.179129)*1e9,1) 0 0 / 1) srgb calc(1 + -1*r) calc(1 + -1*r) calc(1 + -1*r)))"><rect x="10" y="10" width="180" height="80" fill="var(--_bg)" stroke="var(--_st)" stroke-width="2"/><text x="100" y="50" fill="var(--_tx)">Hello</text><text x="100" y="70" fill="var(--_ct)">Ink</text></svg>"##;
        let resolved = preprocess_svg_foreign_objects(svg);
        let text = std::str::from_utf8(&resolved).expect("utf-8 svg");
        assert!(!text.contains("var(--"), "{text}");
        assert!(!text.contains("color-mix("), "{text}");
        assert!(!text.contains("color(from "), "{text}");
        assert!(text.contains(r##"stroke="#6a6fdc""##), "{text}");
        assert!(text.contains(r##"fill="#1f2240""##), "{text}");
        assert!(text.contains(r##"fill="#ffffff""##), "{text}");

        #[cfg(feature = "svg")]
        {
            let tree = usvg::Tree::from_data(&resolved, &usvg::Options::default())
                .expect("resolved Mermaid v13 SVG must parse in usvg");
            assert!(tree.size().width() > 0.0);
        }
    }

    #[test]
    fn leaves_plain_svg_borrowed_without_allocation() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#123456"/></svg>"##;
        let out = preprocess_svg_foreign_objects(svg);
        assert!(matches!(out, Cow::Borrowed(_)));
    }

    #[test]
    fn bounds_cyclic_and_deeply_nested_css_vars_without_panic() {
        let cyclic = br##"<svg xmlns="http://www.w3.org/2000/svg" style="--a:var(--b);--b:var(--a)"><rect fill="var(--a)"/></svg>"##;
        let out = preprocess_svg_foreign_objects(cyclic);
        assert!(std::str::from_utf8(&out).unwrap().starts_with("<svg"));

        let deep_expr = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" style="--c:{}#ff0000{}"><rect fill="var(--c)"/></svg>"##,
            "color-mix(in srgb,".repeat(40),
            " 50%,#0000ff)".repeat(40)
        );
        let deep_out = preprocess_svg_foreign_objects(deep_expr.as_bytes());
        assert!(std::str::from_utf8(&deep_out).unwrap().starts_with("<svg"));
    }
}

/// Maximum decoded byte size allowed for an inline raster `data:` image inside an SVG.
#[cfg(feature = "svg")]
const MAX_SVG_DATA_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Build hardened `usvg::Options` that forbid all local filesystem access (`<image href="...">`)
/// and reject nested SVG/SVGZ data URIs while allowing bounded raster data URIs.
#[cfg(feature = "svg")]
pub(crate) fn hardened_usvg_options(fontdb: Arc<usvg::fontdb::Database>) -> usvg::Options<'static> {
    let image_href_resolver = usvg::ImageHrefResolver {
        resolve_data: Box::new(|mime: &str, data: Arc<Vec<u8>>, _opts: &usvg::Options| {
            if data.is_empty() || data.len() > MAX_SVG_DATA_IMAGE_BYTES {
                return None;
            }
            match mime.to_ascii_lowercase().as_str() {
                "image/png" => Some(usvg::ImageKind::PNG(data)),
                "image/jpeg" | "image/jpg" => Some(usvg::ImageKind::JPEG(data)),
                "image/gif" => Some(usvg::ImageKind::GIF(data)),
                "image/webp" => Some(usvg::ImageKind::WEBP(data)),
                _ => None,
            }
        }),
        resolve_string: Box::new(|_href: &str, _opts: &usvg::Options| None),
    };
    usvg::Options {
        resources_dir: None,
        fontdb,
        image_href_resolver,
        ..Default::default()
    }
}

#[cfg(all(test, feature = "svg"))]
mod svg_security_tests {
    use super::*;

    fn has_any_image_node(group: &usvg::Group) -> bool {
        for child in group.children() {
            match child {
                usvg::Node::Image(_) => return true,
                usvg::Node::Group(g) if has_any_image_node(g) => return true,
                _ => {}
            }
        }
        false
    }

    #[test]
    fn hardened_usvg_blocks_local_file_and_nested_svg_images() {
        // Minimal valid 1x1 PNG file on disk that must NEVER be read by usvg.
        let png_bytes: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let tmp = std::env::temp_dir().join(format!(
            "sorane-typeset-usvg-block-{}.png",
            std::process::id()
        ));
        std::fs::write(&tmp, png_bytes).unwrap();
        let svg_local = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="{}" width="10" height="10"/></svg>"#,
            tmp.display()
        );
        let opts = hardened_usvg_options(Arc::new(usvg::fontdb::Database::new()));
        let tree = usvg::Tree::from_str(&svg_local, &opts).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert!(
            !has_any_image_node(tree.root()),
            "hardened_usvg_options must block local filesystem <image href>"
        );

        let svg_nested = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciLz4=" width="10" height="10"/></svg>"#;
        let tree_nested = usvg::Tree::from_str(svg_nested, &opts).unwrap();
        assert!(
            !has_any_image_node(tree_nested.root()),
            "hardened_usvg_options must block nested SVG data URIs"
        );

        let svg_data_png = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGMAAQAABQABDQottAAAAABJRU5ErkJggg==" width="10" height="10"/></svg>"#;
        let tree_png = usvg::Tree::from_str(svg_data_png, &opts).unwrap();
        assert!(
            has_any_image_node(tree_png.root()),
            "hardened_usvg_options should still allow inline raster PNG data URIs"
        );
    }
}
