// SPDX-License-Identifier: MIT OR Apache-2.0

//! Local asset path containment, bounded file I/O, image data-URI inlining, and CSS `@import` resolution.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};

use crate::{TypesetError, css::parse_stylesheet, util::find_html_tag_end};

use super::{MAX_CSS_IMPORT_DEPTH, MAX_LOCAL_IMAGE_BYTES, rewrite::percent_decode_utf8};

pub(super) fn validate_relative_resource_url(url: &str) -> Result<&Path, TypesetError> {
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

pub(super) fn resolve_contained_file(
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
                let raw_end = crate::util::find_ascii_ci(&html[cursor..], &close_pat)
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
            let Some(close_rel) = crate::util::find_ascii_ci(&out[css_start..], "</style>") else {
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
    if crate::util::find_ascii_ci(css, "url(").is_none() {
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
