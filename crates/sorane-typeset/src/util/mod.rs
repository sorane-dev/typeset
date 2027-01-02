// SPDX-License-Identifier: MIT OR Apache-2.0

//! Low-level internal utilities shared across DOM, CSS, SVG, layout, PDF, EPUB, and WebPub.
//!
//! Keeping leaf helpers here prevents circular dependencies between higher-level pipeline stages
//! and ensures a single source of truth for XML/HTML scanning, escaping, hashing, and raster
//! header probing.

pub(crate) mod image_probe;

/// Returns `true` if `c` is a legal XML 1.0 character.
pub(crate) fn is_valid_xml_char(c: char) -> bool {
    matches!(
        c as u32,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

/// Append `raw` to `out`, escaping XML/HTML special characters (`'&'`, `'<'`, `'>'`, `'"'`, `'\''`
/// as `&#39;`) and stripping characters disallowed in XML 1.0.
pub(crate) fn push_xml_escaped(raw: &str, out: &mut String) {
    for ch in raw.chars() {
        if !is_valid_xml_char(ch) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
}

/// Return an HTML/XHTML-escaped copy of `raw` (using `&#39;` for single quotes and stripping
/// characters disallowed in XML 1.0).
pub(crate) fn escape_html_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    push_xml_escaped(raw, &mut out);
    out
}

/// Return a strict XML 1.0-escaped copy of `raw` (using `&apos;` for single quotes and stripping
/// characters disallowed in XML 1.0), suitable for XMP / XML text nodes.
pub(crate) fn escape_xml_apos(raw: &str) -> String {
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
            other => out.push(other),
        }
    }
    out
}

/// Scan an HTML/XML start tag slice (starting at or after `<`) for the byte index of the closing
/// `>`, ignoring `>` inside single- or double-quoted attribute values.
pub(crate) fn find_html_tag_end(s: &str) -> Option<usize> {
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

/// ASCII case-insensitive substring search returning the byte offset of the first match.
pub(crate) fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let nb = needle.as_bytes();
    let hb = haystack.as_bytes();
    if nb.is_empty() || hb.len() < nb.len() {
        return None;
    }
    hb.windows(nb.len())
        .position(|w| w.eq_ignore_ascii_case(nb))
}

/// Find the byte offset of the `)` matching an already-opened `(` (initial depth = 1),
/// respecting single/double quotes and backslash escapes.
pub(crate) fn find_matching_paren(after_open: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    let mut escape = false;
    for (idx, ch) in after_open.char_indices() {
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
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

/// Find the byte offset in `s` of the `)` matching the `(` at `open_paren_idx`.
pub(crate) fn find_matching_paren_at(s: &str, open_paren_idx: usize) -> Option<usize> {
    let after = s.get(open_paren_idx + 1..)?;
    if s.as_bytes().get(open_paren_idx) != Some(&b'(') {
        return None;
    }
    find_matching_paren(after).map(|rel| open_paren_idx + 1 + rel)
}

/// Split `raw` on top-level `delim` characters (outside `(...)` and quoted strings),
/// returning untrimmed slices including empty segments.
pub(crate) fn split_top_level_delim(raw: &str, delim: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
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
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if depth == 0 && c == delim => {
                parts.push(&raw[start..idx]);
                start = idx + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&raw[start..]);
    parts
}

/// Split a CSS value on top-level commas (outside `(...)` and quoted strings), trimming each
/// segment. Returns an empty `Vec` for whitespace-only input; preserves empty middle/trailing
/// segments when commas are present.
pub(crate) fn split_top_level_commas(raw: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = split_top_level_delim(raw, ',')
        .into_iter()
        .map(str::trim)
        .collect();
    if parts.len() == 1 && parts[0].is_empty() {
        parts.clear();
    }
    parts
}

/// Split a CSS value on top-level commas (outside `(...)` and quoted strings), trimming and
/// discarding empty segments.
pub(crate) fn split_top_level_commas_non_empty(raw: &str) -> Vec<&str> {
    split_top_level_delim(raw, ',')
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// Deterministic 64-bit FNV-1a hash used for content fingerprinting and asset naming.
pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::{image_probe::*, *};

    #[test]
    fn xml_escape_strips_invalid_controls_and_escapes_entities() {
        assert_eq!(escape_html_text("a\0<b>'\"&"), "a&lt;b&gt;&#39;&quot;&amp;");
        assert_eq!(escape_xml_apos("a\0<b>'\"&"), "a&lt;b&gt;&apos;&quot;&amp;");
    }

    #[test]
    fn html_tag_end_respects_quotes() {
        assert_eq!(find_html_tag_end(r#"img alt="a > b" src="x">"#), Some(23));
        assert_eq!(find_html_tag_end(r#"img alt='>' >"#), Some(12));
    }

    #[test]
    fn paren_and_comma_splitting_respect_nesting_and_quotes() {
        assert_eq!(find_matching_paren("a, f(')'), b) rest"), Some(12));
        assert_eq!(
            split_top_level_commas("rgb(1, 2, 3), 'a,b', "),
            vec!["rgb(1, 2, 3)", "'a,b'", ""]
        );
        assert_eq!(
            split_top_level_commas_non_empty("rgb(1, 2, 3), 'a,b', "),
            vec!["rgb(1, 2, 3)", "'a,b'"]
        );
    }

    #[test]
    fn image_probe_validates_png_ihdr_and_webp_vp8l_signature() {
        let mut png = vec![0u8; 26];
        png[0..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&640u32.to_be_bytes());
        png[20..24].copy_from_slice(&480u32.to_be_bytes());
        png[25] = 2;
        assert_eq!(
            probe_raster_image(ImageFormat::Png, &png),
            Some(RasterImageInfo {
                width: 640,
                height: 480,
                color_space: RasterColorSpace::Rgb,
            })
        );
        png[12..16].copy_from_slice(b"FAKE");
        assert_eq!(probe_raster_image(ImageFormat::Png, &png), None);

        let mut webp = vec![0u8; 30];
        webp[0..4].copy_from_slice(b"RIFF");
        webp[8..12].copy_from_slice(b"WEBP");
        webp[12..16].copy_from_slice(b"VP8L");
        webp[20] = 0x00; // invalid VP8L signature byte (must be 0x2F)
        assert_eq!(probe_raster_image(ImageFormat::Webp, &webp), None);
        webp[20] = 0x2F;
        let packed: u32 = (99u32) | (199u32 << 14);
        webp[21..25].copy_from_slice(&packed.to_le_bytes());
        assert_eq!(
            detect_raster_dimensions(&webp, ImageFormat::Webp),
            Some((100, 200))
        );
    }
}
