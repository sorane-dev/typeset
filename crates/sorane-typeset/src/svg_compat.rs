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
use std::collections::HashMap;
#[cfg(feature = "svg")]
use std::sync::Arc;

mod css_vars;

/// Maximum raw SVG byte length accepted for rendering or EPUB packaging (8 MiB).
pub(crate) const MAX_SVG_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of raw XML elements permitted in a single SVG document.
#[cfg(feature = "svg")]
const MAX_SVG_XML_NODES: usize = 32_768;
/// Maximum expanded node count after resolving `<use href="#...">` DAG references.
#[cfg(feature = "svg")]
const MAX_SVG_EXPANDED_NODES: usize = 65_536;
/// Maximum number of `<filter>` elements permitted in a single SVG document.
#[cfg(feature = "svg")]
const MAX_SVG_FILTERS: usize = 64;
/// Maximum XML nesting depth accepted during SVG pre-validation.
#[cfg(feature = "svg")]
const MAX_SVG_XML_DEPTH: usize = 512;

/// Returns `true` if `c` is a legal XML 1.0 character.
pub(crate) fn is_valid_xml_char(c: char) -> bool {
    matches!(
        c as u32,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

/// Resolve Mermaid v13 CSS custom properties / CSS Color 5 functions and convert HTML
/// `<foreignObject>` labels inside `svg_bytes` into standard static SVG elements.
///
/// Properly skips XML comments (`<!-- ... -->`) and CDATA sections (`<![CDATA[ ... ]]>`) so
/// commented tags cannot cause XML breakout or element smuggling.
pub(crate) fn preprocess_svg_foreign_objects(svg_bytes: &[u8]) -> Cow<'_, [u8]> {
    if svg_bytes.len() > MAX_SVG_BYTES || svg_bytes.starts_with(&[0x1f, 0x8b]) {
        return Cow::Borrowed(svg_bytes);
    }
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
        let Some(lt_rel) = rest.find('<') else {
            out.push_str(rest);
            break;
        };
        let abs_lt = cursor + lt_rel;
        out.push_str(&svg[cursor..abs_lt]);
        let after_lt = &svg[abs_lt..];

        // Skip XML comments verbatim.
        if after_lt.starts_with("<!--") {
            let end = after_lt
                .find("-->")
                .map(|p| abs_lt + p + 3)
                .unwrap_or(svg.len());
            out.push_str(&svg[abs_lt..end]);
            cursor = end;
            continue;
        }
        // Skip CDATA sections verbatim.
        if after_lt.starts_with("<![CDATA[") {
            let end = after_lt
                .find("]]>")
                .map(|p| abs_lt + p + 3)
                .unwrap_or(svg.len());
            out.push_str(&svg[abs_lt..end]);
            cursor = end;
            continue;
        }

        let fo_len = "<foreignobject".len();
        let is_fo = after_lt
            .as_bytes()
            .get(..fo_len)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"<foreignobject"))
            && matches!(
                after_lt.as_bytes().get(fo_len).copied(),
                Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
            );
        if !is_fo {
            out.push('<');
            cursor = abs_lt + 1;
            continue;
        }

        let tag_body_start = abs_lt + fo_len;
        let Some(open_end_rel) = find_tag_close(&svg[tag_body_start..]) else {
            out.push_str(after_lt);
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
            let Some((close_start, close_end)) = find_closing_foreign_object(&svg[content_start..])
            else {
                out.push_str(after_lt);
                break;
            };
            (
                &svg[content_start..content_start + close_start],
                content_start + close_end,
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

/// Find the matching `</foreignObject>` outside XML comments and CDATA sections.
/// Returns `(close_tag_start, byte_after_close_gt)` relative to `s`.
fn find_closing_foreign_object(s: &str) -> Option<(usize, usize)> {
    let mut i = 0usize;
    let close_len = "</foreignobject".len();
    while i < s.len() {
        let rel_lt = s[i..].find('<')?;
        let lt = i + rel_lt;
        let tail = &s[lt..];
        if tail.starts_with("<!--") {
            let end = tail.find("-->")?;
            i = lt + end + 3;
            continue;
        }
        if tail.starts_with("<![CDATA[") {
            let end = tail.find("]]>")?;
            i = lt + end + 3;
            continue;
        }
        if tail
            .as_bytes()
            .get(..close_len)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"</foreignobject"))
            && matches!(
                tail.as_bytes().get(close_len).copied(),
                Some(b' ' | b'\t' | b'\r' | b'\n' | b'>')
            )
        {
            let gt_rel = tail[close_len..].find('>')?;
            return Some((lt, lt + close_len + gt_rel + 1));
        }
        i = lt + 1;
    }
    None
}

/// Pre-validate raw SVG bytes before handing them to `usvg::Tree::from_str`.
///
/// Enforces:
/// - Maximum raw size (`<= MAX_SVG_BYTES`), valid UTF-8, and rejection of gzip/SVGZ bombs.
/// - Rejection of XML DTD / entity declarations (`<!DOCTYPE`, `<!ENTITY`).
/// - Element count cap (`<= MAX_SVG_XML_NODES`) and nesting depth cap (`<= MAX_SVG_XML_DEPTH`).
/// - Memoized `<use href="#...">` DAG expansion cap (`<= MAX_SVG_EXPANDED_NODES`) against
///   exponential "SVG billion laughs" payloads.
/// - Filter count (`<= MAX_SVG_FILTERS`) and `feGaussianBlur` / `feTurbulence` complexity bounds.
#[cfg(feature = "svg")]
pub(crate) fn validate_svg_for_rendering(svg_bytes: &[u8]) -> Result<&str, &'static str> {
    if svg_bytes.is_empty() {
        return Err("empty SVG payload");
    }
    if svg_bytes.len() > MAX_SVG_BYTES {
        return Err("SVG payload exceeds size limit");
    }
    if svg_bytes.starts_with(&[0x1f, 0x8b]) {
        return Err("gzip/SVGZ compressed SVG is not allowed");
    }
    let svg = std::str::from_utf8(svg_bytes).map_err(|_| "SVG payload is not valid UTF-8")?;

    struct SvgElemNode {
        children: Vec<usize>,
        use_target: Option<String>,
    }

    let mut nodes: Vec<SvgElemNode> = Vec::new();
    let mut id_to_node: HashMap<String, usize> = HashMap::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut filter_count: usize = 0;

    let mut i = 0usize;
    while i < svg.len() {
        let Some(rel_lt) = svg[i..].find('<') else {
            break;
        };
        let lt = i + rel_lt;
        let tail = &svg[lt..];

        if tail.starts_with("<!--") {
            let Some(end) = tail.find("-->") else {
                return Err("unterminated XML comment in SVG");
            };
            i = lt + end + 3;
            continue;
        }
        if tail.starts_with("<![CDATA[") {
            let Some(end) = tail.find("]]>") else {
                return Err("unterminated CDATA section in SVG");
            };
            i = lt + end + 3;
            continue;
        }
        if tail.starts_with("<?") {
            let Some(end) = tail.find("?>") else {
                return Err("unterminated processing instruction in SVG");
            };
            i = lt + end + 2;
            continue;
        }
        if tail.starts_with("<!") {
            if tail
                .as_bytes()
                .get(..9)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"<!doctype"))
                || tail
                    .as_bytes()
                    .get(..8)
                    .is_some_and(|p| p.eq_ignore_ascii_case(b"<!entity"))
            {
                return Err("XML DTD/ENTITY declarations are forbidden in SVG");
            }
            let Some(gt) = tail.find('>') else {
                return Err("unterminated XML declaration in SVG");
            };
            i = lt + gt + 1;
            continue;
        }
        if tail.starts_with("</") {
            let Some(gt) = tail.find('>') else {
                return Err("unterminated closing tag in SVG");
            };
            stack.pop();
            i = lt + gt + 1;
            continue;
        }

        // Start tag `<name ...>` or `<name .../>`.
        let Some(gt_rel) = find_tag_close(&tail[1..]) else {
            return Err("unterminated start tag in SVG");
        };
        let tag_inner = &tail[1..1 + gt_rel];
        let self_closing = tag_inner.trim_end().ends_with('/');
        let inner_clean = tag_inner.trim_end().strip_suffix('/').unwrap_or(tag_inner);
        let name_end = inner_clean
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(inner_clean.len());
        let raw_tag = &inner_clean[..name_end];
        let local_tag = raw_tag.rsplit(':').next().unwrap_or(raw_tag);
        let attrs = &inner_clean[name_end..];

        if nodes.len() >= MAX_SVG_XML_NODES {
            return Err("SVG element count exceeds limit");
        }
        if stack.len() >= MAX_SVG_XML_DEPTH {
            return Err("SVG nesting depth exceeds limit");
        }

        if local_tag.eq_ignore_ascii_case("filter") {
            filter_count += 1;
            if filter_count > MAX_SVG_FILTERS {
                return Err("SVG filter count exceeds limit");
            }
        } else if local_tag.eq_ignore_ascii_case("feGaussianBlur")
            && let Some(sd) = extract_attr(attrs, "stdDeviation")
            && sd
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .any(|tok| {
                    tok.parse::<f32>()
                        .ok()
                        .is_none_or(|v| !v.is_finite() || v.abs() > 100.0)
                })
        {
            return Err("SVG feGaussianBlur stdDeviation exceeds limit");
        } else if local_tag.eq_ignore_ascii_case("feTurbulence")
            && let Some(oct) = extract_attr(attrs, "numOctaves")
            && oct.trim().parse::<u32>().ok().is_none_or(|v| v > 8)
        {
            return Err("SVG feTurbulence numOctaves exceeds limit");
        }

        let use_target = if local_tag.eq_ignore_ascii_case("use") {
            extract_attr(attrs, "href")
                .or_else(|| extract_attr(attrs, "xlink:href"))
                .map(str::trim)
                .and_then(|u| u.strip_prefix('#'))
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
        } else {
            None
        };

        let node_idx = nodes.len();
        nodes.push(SvgElemNode {
            children: Vec::new(),
            use_target,
        });
        if let Some(id_val) = extract_attr(attrs, "id")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            id_to_node.entry(id_val.to_owned()).or_insert(node_idx);
        }
        if let Some(&parent) = stack.last() {
            nodes[parent].children.push(node_idx);
        } else {
            roots.push(node_idx);
        }
        if !self_closing {
            stack.push(node_idx);
        }

        i = lt + 1 + gt_rel + 1;
    }

    // Memoized DAG expansion check for `<use href="#...">`.
    let mut memo: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut visiting: Vec<bool> = vec![false; nodes.len()];
    let mut total_expanded = 0usize;

    fn expanded_count(
        idx: usize,
        nodes: &[SvgElemNode],
        id_to_node: &HashMap<String, usize>,
        memo: &mut [Option<usize>],
        visiting: &mut [bool],
        depth: usize,
    ) -> usize {
        if let Some(v) = memo[idx] {
            return v;
        }
        if visiting[idx] || depth >= MAX_SVG_XML_DEPTH {
            return 1;
        }
        visiting[idx] = true;
        let mut total = 1usize;
        for &child in &nodes[idx].children {
            total = total.saturating_add(expanded_count(
                child,
                nodes,
                id_to_node,
                memo,
                visiting,
                depth + 1,
            ));
            if total > MAX_SVG_EXPANDED_NODES {
                break;
            }
        }
        if total <= MAX_SVG_EXPANDED_NODES
            && let Some(ref target_id) = nodes[idx].use_target
            && let Some(&target_idx) = id_to_node.get(target_id)
        {
            total = total.saturating_add(expanded_count(
                target_idx,
                nodes,
                id_to_node,
                memo,
                visiting,
                depth + 1,
            ));
        }
        visiting[idx] = false;
        memo[idx] = Some(total);
        total
    }

    for root in roots {
        total_expanded = total_expanded.saturating_add(expanded_count(
            root,
            &nodes,
            &id_to_node,
            &mut memo,
            &mut visiting,
            0,
        ));
        if total_expanded > MAX_SVG_EXPANDED_NODES {
            return Err("SVG <use> expansion exceeds safe node budget");
        }
    }

    Ok(svg)
}

/// Sanitize a standalone SVG image payload before packaging it into an EPUB 3.3 archive.
///
/// Strips DTD/ENTITY declarations, active/scriptable elements (`<script>`, `<foreignObject>`,
/// `<handler>`, `<animate*>`, `<set>`, `<iframe>`, `<object>`, `<embed>`, etc.), `on*` event
/// handlers, unsafe URI schemes (`javascript:`, `vbscript:`, `data:text/html`, external URLs),
/// and XML 1.0 illegal characters.
pub(crate) fn sanitize_svg_for_epub(svg_bytes: &[u8]) -> Option<Vec<u8>> {
    if svg_bytes.is_empty()
        || svg_bytes.len() > MAX_SVG_BYTES
        || svg_bytes.starts_with(&[0x1f, 0x8b])
    {
        return None;
    }
    let preprocessed = preprocess_svg_foreign_objects(svg_bytes);
    let svg = std::str::from_utf8(&preprocessed).ok()?;

    let mut out = String::with_capacity(svg.len());
    let mut i = 0usize;
    let mut skip_depth: usize = 0;

    while i < svg.len() {
        let Some(rel_lt) = svg[i..].find('<') else {
            if skip_depth == 0 {
                push_valid_xml_raw(&svg[i..], &mut out);
            }
            break;
        };
        let lt = i + rel_lt;
        if skip_depth == 0 {
            push_valid_xml_raw(&svg[i..lt], &mut out);
        }
        let tail = &svg[lt..];

        // Sanitize XML comments cleanly.
        if tail.starts_with("<!--") {
            let end = tail.find("-->").map(|p| p + 3).unwrap_or(tail.len());
            if skip_depth == 0 && end >= 7 {
                let comment_body = &tail[4..end - 3];
                out.push_str("<!--");
                out.push_str(&sanitize_xml_comment_str(comment_body));
                out.push_str("-->");
            }
            i = lt + end;
            continue;
        }
        // Preserve CDATA body (stripped of illegal XML chars) when not skipping.
        if tail.starts_with("<![CDATA[") {
            let end = tail.find("]]>").map(|p| p + 3).unwrap_or(tail.len());
            if skip_depth == 0 && end >= 12 {
                out.push_str("<![CDATA[");
                push_valid_xml_raw(&tail[9..end - 3], &mut out);
                out.push_str("]]>");
            }
            i = lt + end;
            continue;
        }
        // Only preserve standard `<?xml ...?>` declaration; drop other processing instructions.
        if tail.starts_with("<?") {
            let end = tail.find("?>").map(|p| p + 2).unwrap_or(tail.len());
            if skip_depth == 0
                && tail
                    .as_bytes()
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case(b"<?xml"))
                && matches!(
                    tail.as_bytes().get(5).copied(),
                    Some(b' ' | b'\t' | b'\r' | b'\n' | b'?')
                )
            {
                push_valid_xml_raw(&tail[..end], &mut out);
            }
            i = lt + end;
            continue;
        }
        // Strip `<!DOCTYPE ...>` (including internal subsets `[...]`) and other `<!...>` declarations.
        if tail.starts_with("<!") {
            let end = skip_xml_declaration(tail);
            i = lt + end;
            continue;
        }
        // Closing tag.
        if tail.starts_with("</") {
            let Some(gt) = tail.find('>') else {
                break;
            };
            let raw_name = tail[2..gt].trim();
            if skip_depth > 0 {
                skip_depth -= 1;
            } else if is_valid_xml_qname(raw_name) && !is_forbidden_svg_element(raw_name) {
                out.push_str("</");
                out.push_str(raw_name);
                out.push('>');
            }
            i = lt + gt + 1;
            continue;
        }

        // Start tag.
        let Some(gt_rel) = find_tag_close(&tail[1..]) else {
            break;
        };
        let tag_inner = &tail[1..1 + gt_rel];
        let self_closing = tag_inner.trim_end().ends_with('/');
        let inner_clean = tag_inner.trim_end().strip_suffix('/').unwrap_or(tag_inner);
        let name_end = inner_clean
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(inner_clean.len());
        let raw_name = &inner_clean[..name_end];
        let attrs = &inner_clean[name_end..];

        if skip_depth > 0 || !is_valid_xml_qname(raw_name) || is_forbidden_svg_element(raw_name) {
            if !self_closing {
                skip_depth += 1;
            }
            i = lt + 1 + gt_rel + 1;
            continue;
        }

        out.push('<');
        out.push_str(raw_name);
        write_sanitized_svg_attrs(attrs, &mut out);
        if self_closing {
            out.push_str("/>");
        } else {
            out.push('>');
        }
        i = lt + 1 + gt_rel + 1;
    }

    let bytes = out.into_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SVG_BYTES {
        None
    } else {
        Some(bytes)
    }
}

fn skip_xml_declaration(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 2usize;
    let mut bracket_depth = 0usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'[' {
            bracket_depth += 1;
        } else if b == b']' {
            bracket_depth = bracket_depth.saturating_sub(1);
        } else if b == b'>' && bracket_depth == 0 {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn is_forbidden_svg_element(raw_name: &str) -> bool {
    let local = raw_name.rsplit(':').next().unwrap_or(raw_name);
    matches!(
        local.to_ascii_lowercase().as_str(),
        "script"
            | "foreignobject"
            | "handler"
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
            | "animate"
            | "animatemotion"
            | "animatetransform"
            | "animatecolor"
            | "set"
    )
}

fn is_valid_xml_qname(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    let mut parts = name.split(':');
    let Some(first) = parts.next() else {
        return false;
    };
    let is_ncname = |s: &str| {
        let mut chars = s.chars();
        let Some(c0) = chars.next() else {
            return false;
        };
        (c0.is_ascii_alphabetic() || c0 == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    if !is_ncname(first) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(second) => is_ncname(second) && parts.next().is_none(),
    }
}

fn is_safe_svg_attr_uri(raw_val: &str) -> bool {
    let decoded = decode_html_entities(raw_val);
    let cleaned: String = decoded
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
        .collect();
    if cleaned.is_empty() || cleaned.starts_with('#') {
        return true;
    }
    let lower = cleaned.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("data:") {
        let Some((header, _)) = rest.split_once(',') else {
            return false;
        };
        let mut parts = header.split(';');
        let mime = parts.next().unwrap_or("").trim();
        let is_b64 = parts.any(|p| p.trim() == "base64");
        return is_b64
            && matches!(
                mime,
                "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp"
            );
    }
    false
}

fn write_sanitized_svg_attrs(attrs: &str, out: &mut String) {
    let bytes = attrs.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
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
        let (val, next_i) = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            let vs = i + 1;
            let mut ve = vs;
            while ve < bytes.len() && bytes[ve] != q {
                ve += 1;
            }
            (&attrs[vs..ve], (ve + 1).min(bytes.len()))
        } else {
            let vs = i;
            let mut ve = vs;
            while ve < bytes.len() && !bytes[ve].is_ascii_whitespace() && bytes[ve] != b'>' {
                ve += 1;
            }
            (&attrs[vs..ve], ve)
        };
        i = next_i;

        if !is_valid_xml_qname(attr_name) {
            continue;
        }
        let local = attr_name.rsplit(':').next().unwrap_or(attr_name);
        let lower_local = local.to_ascii_lowercase();
        // Strip all event handlers and dangerous active attributes.
        if lower_local.starts_with("on") || lower_local == "srcdoc" {
            continue;
        }
        if matches!(
            lower_local.as_str(),
            "href" | "src" | "action" | "formaction" | "data" | "poster"
        ) && !is_safe_svg_attr_uri(val)
        {
            continue;
        }
        if lower_local == "style" {
            let decoded_style = decode_html_entities(val);
            let lower_style = decoded_style.to_ascii_lowercase();
            if lower_style.contains("javascript:")
                || lower_style.contains("vbscript:")
                || lower_style.contains("expression(")
                || lower_style.contains("behavior:")
                || lower_style.contains("-moz-binding")
                || lower_style.contains("@import")
                || (lower_style.contains("url(") && !lower_style.contains("url(#"))
            {
                continue;
            }
        }
        let decoded_val = decode_html_entities(val);
        out.push(' ');
        out.push_str(attr_name);
        out.push_str("=\"");
        out.push_str(&escape_xml(&decoded_val));
        out.push('"');
    }
}

fn push_valid_xml_raw(raw: &str, out: &mut String) {
    for ch in raw.chars() {
        if is_valid_xml_char(ch) {
            out.push(ch);
        }
    }
}

pub(crate) fn sanitize_xml_comment_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        if ch == '-' {
            if prev_dash {
                out.push(' ');
            }
            out.push('-');
            prev_dash = true;
        } else {
            out.push(ch);
            prev_dash = false;
        }
    }
    if out.ends_with('-') {
        out.push(' ');
    }
    out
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
    if !x_anchor.is_finite()
        || !first_y.is_finite()
        || !font_size.is_finite()
        || !line_h.is_finite()
    {
        return None;
    }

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
    if let Some(hex) = lower.strip_prefix('#') {
        return matches!(hex.len(), 3 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|s| s.strip_suffix(')'))
    {
        return !inner.is_empty()
            && inner.len() <= 64
            && inner.bytes().all(|b| {
                b.is_ascii_digit()
                    || b.is_ascii_whitespace()
                    || matches!(b, b',' | b'.' | b'%' | b'/' | b'+' | b'-')
            });
    }
    !lower.is_empty() && lower.len() <= 32 && lower.chars().all(|c| c.is_ascii_alphabetic())
}

fn extract_html_lines(html: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    let bytes = html.as_bytes();
    let mut skip_raw_tag: Option<&'static str> = None;

    while i < bytes.len() {
        if let Some(raw_tag) = skip_raw_tag {
            let close_pat = if raw_tag == "script" {
                "</script"
            } else {
                "</style"
            };
            if let Some(rel) = find_ascii_ci(&html[i..], close_pat) {
                let close_start = i + rel;
                if let Some(gt) = html[close_start..].find('>') {
                    i = close_start + gt + 1;
                    skip_raw_tag = None;
                    continue;
                }
            }
            break;
        }
        if bytes[i] == b'<' {
            if html[i..].starts_with("<!--") {
                if let Some(end) = html[i..].find("-->") {
                    i += end + 3;
                    continue;
                }
                break;
            }
            let Some(gt_rel) = find_tag_close(&html[i + 1..]).map(|p| p + 1) else {
                break;
            };
            let tag_raw = &html[i + 1..i + gt_rel];
            let self_closing = tag_raw.trim_end().ends_with('/');
            let tag_norm = tag_raw
                .trim()
                .trim_end_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !self_closing && tag_norm == "script" {
                skip_raw_tag = Some("script");
            } else if !self_closing && tag_norm == "style" {
                skip_raw_tag = Some("style");
            } else if matches!(tag_norm.as_str(), "br" | "/p" | "/div" | "/li" | "/tr") {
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
                } else if is_valid_xml_char(ch) {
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
                .and_then(char::from_u32)
                .filter(|&c| is_valid_xml_char(c)),
            e if e.starts_with('#') => e[1..]
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .filter(|&c| is_valid_xml_char(c)),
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
        if !is_valid_xml_char(ch) {
            continue;
        }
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

/// Maximum single pixel dimension permitted for decoded raster images (PNG/JPEG/WebP/GIF).
pub(crate) const MAX_RASTER_IMAGE_DIM: u32 = 16_384;
/// Maximum total pixel count permitted for a single raster image (~256 MiB RGBA ceiling).
pub(crate) const MAX_RASTER_IMAGE_PIXELS: u64 = 64_000_000;

/// Parse raster image header dimensions `(width, height)` for PNG, JPEG, WebP, or GIF.
#[cfg(feature = "svg")]
pub(crate) fn parse_raster_dimensions_by_mime(
    bytes: &[u8],
    mime_lower: &str,
) -> Option<(u32, u32)> {
    match mime_lower {
        "image/png" => {
            if bytes.len() >= 24
                && &bytes[0..8] == b"\x89PNG\r\n\x1a\n"
                && &bytes[12..16] == b"IHDR"
            {
                let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
                let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
                return (w > 0 && h > 0).then_some((w, h));
            }
            None
        }
        "image/gif" => {
            if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
                let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
                let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
                return (w > 0 && h > 0).then_some((w, h));
            }
            None
        }
        "image/webp" => {
            if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                match &bytes[12..16] {
                    b"VP8X" => {
                        let w = 1
                            + (u32::from(bytes[24])
                                | (u32::from(bytes[25]) << 8)
                                | (u32::from(bytes[26]) << 16));
                        let h = 1
                            + (u32::from(bytes[27])
                                | (u32::from(bytes[28]) << 8)
                                | (u32::from(bytes[29]) << 16));
                        return (w > 0 && h > 0).then_some((w, h));
                    }
                    b"VP8 " if bytes[23..26] == [0x9d, 0x01, 0x2a] => {
                        let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff);
                        let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff);
                        return (w > 0 && h > 0).then_some((w, h));
                    }
                    b"VP8L" if bytes[20] == 0x2f => {
                        let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                        let w = (bits & 0x3fff) + 1;
                        let h = ((bits >> 14) & 0x3fff) + 1;
                        return (w > 0 && h > 0).then_some((w, h));
                    }
                    _ => {}
                }
            }
            None
        }
        "image/jpeg" | "image/jpg" => {
            if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
                return None;
            }
            let mut i = 2usize;
            while i + 1 < bytes.len() {
                if bytes[i] != 0xFF {
                    i += 1;
                    continue;
                }
                while i < bytes.len() && bytes[i] == 0xFF {
                    i += 1;
                }
                if i >= bytes.len() {
                    break;
                }
                let marker = bytes[i];
                i += 1;
                if marker == 0xD9 || marker == 0xDA {
                    break;
                }
                if marker == 0x00 || marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
                    continue;
                }
                if i + 2 > bytes.len() {
                    break;
                }
                let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
                if seg_len < 2 || i + seg_len > bytes.len() {
                    break;
                }
                if matches!(
                    marker,
                    0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
                ) && seg_len >= 7
                {
                    let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                    let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                    return (w > 0 && h > 0).then_some((w, h));
                }
                i += seg_len;
            }
            None
        }
        _ => None,
    }
}

/// Validate that decoded raster image dimensions are non-zero and bounded against decompression bombs.
pub(crate) fn validate_raster_dimensions(w: u32, h: u32) -> bool {
    w > 0
        && h > 0
        && w <= MAX_RASTER_IMAGE_DIM
        && h <= MAX_RASTER_IMAGE_DIM
        && u64::from(w) * u64::from(h) <= MAX_RASTER_IMAGE_PIXELS
}

/// Maximum decoded byte size allowed for an inline raster `data:` image inside an SVG.
#[cfg(feature = "svg")]
const MAX_SVG_DATA_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Build hardened `usvg::Options` that forbid all local filesystem access (`<image href="...">`)
/// and reject nested SVG/SVGZ data URIs and raster decompression bombs while allowing bounded
/// raster data URIs.
#[cfg(feature = "svg")]
pub(crate) fn hardened_usvg_options(fontdb: Arc<usvg::fontdb::Database>) -> usvg::Options<'static> {
    let image_href_resolver = usvg::ImageHrefResolver {
        resolve_data: Box::new(|mime: &str, data: Arc<Vec<u8>>, _opts: &usvg::Options| {
            if data.is_empty() || data.len() > MAX_SVG_DATA_IMAGE_BYTES {
                return None;
            }
            let lower = mime.to_ascii_lowercase();
            let (w, h) = parse_raster_dimensions_by_mime(&data, &lower)?;
            if !validate_raster_dimensions(w, h) {
                return None;
            }
            match lower.as_str() {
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

/// Preprocess, validate (against SVGZ bombs, DTD/XXE, `<use>` billion laughs, and filter DoS),
/// and parse an SVG byte slice with [`hardened_usvg_options`] via `usvg::Tree::from_str`.
#[cfg(feature = "svg")]
pub(crate) fn parse_hardened_svg_tree(
    svg_bytes: &[u8],
    fontdb: Arc<usvg::fontdb::Database>,
) -> Option<usvg::Tree> {
    if svg_bytes.is_empty()
        || svg_bytes.len() > MAX_SVG_BYTES
        || svg_bytes.starts_with(&[0x1f, 0x8b])
    {
        return None;
    }
    let normalized = preprocess_svg_foreign_objects(svg_bytes);
    let validated = validate_svg_for_rendering(&normalized).ok()?;
    let opts = hardened_usvg_options(fontdb);
    usvg::Tree::from_str(validated, &opts).ok()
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
