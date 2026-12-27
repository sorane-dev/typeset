// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust SVG compatibility preprocessing for `<foreignObject>` HTML labels (e.g. Mermaid).
//!
//! `usvg` ignores `<foreignObject>` nodes, which leaves Mermaid flowchart node labels blank.
//! This pass converts simple HTML `<foreignObject>` labels into standard SVG `<text>`/`<tspan>`
//! nodes while leaving SVGs without `<foreignObject>` untouched (zero allocation).

use std::borrow::Cow;

/// Convert HTML `<foreignObject>` labels inside `svg_bytes` into SVG `<text>`/`<tspan>` elements.
pub(crate) fn preprocess_svg_foreign_objects(svg_bytes: &[u8]) -> Cow<'_, [u8]> {
    let Ok(svg) = std::str::from_utf8(svg_bytes) else {
        return Cow::Borrowed(svg_bytes);
    };
    if !contains_ascii_ci(svg, "<foreignobject") {
        return Cow::Borrowed(svg_bytes);
    }

    let mut out = String::with_capacity(svg.len());
    let mut cursor = 0usize;
    let mut changed = false;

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
        .filter(|&v| v.is_finite() && v > 0.0);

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
    find_ascii_ci(haystack, needle_lower).is_some()
}

fn find_ascii_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    let nb = needle_lower.as_bytes();
    let hb = haystack.as_bytes();
    if nb.is_empty() || hb.len() < nb.len() {
        return None;
    }
    hb.windows(nb.len())
        .position(|w| w.eq_ignore_ascii_case(nb))
}

fn find_tag_close(s: &str) -> Option<usize> {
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
