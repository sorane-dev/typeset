// SPDX-License-Identifier: MIT OR Apache-2.0

//! Bounded `data:` URI image decoding, raster/SVG intrinsic sizing, and line-height resolution.

use super::*;

/// Maximum decoded byte size accepted for an inline `data:` URI image (16 MiB).
pub(crate) const MAX_DATA_URI_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub(in crate::layout) const MAX_DATA_URI_BASE64_LEN: usize = (MAX_DATA_URI_IMAGE_BYTES / 3 + 2) * 4;

/// Decoded payload from an inline `data:` image URI.
pub(crate) enum DecodedImageData {
    Svg(Vec<u8>),
    Raster(Vec<u8>, ImageFormat),
}

pub(in crate::layout) fn decode_bounded_base64(raw: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let trimmed = raw.trim();
    if trimmed.len() > MAX_DATA_URI_BASE64_LEN {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .ok()?;
    (bytes.len() <= MAX_DATA_URI_IMAGE_BYTES).then_some(bytes)
}

/// Decode a bounded `data:` image URI (SVG base64/percent-encoded, PNG, JPEG, or WebP).
pub(crate) fn decode_image_data_uri(uri: &str) -> Option<DecodedImageData> {
    let trimmed = uri.trim();
    if let Some(rest) = trimmed.strip_prefix("data:image/svg+xml") {
        let bytes = if let Some(b64) = rest
            .strip_prefix(";base64,")
            .or_else(|| rest.strip_prefix(";charset=utf-8;base64,"))
        {
            decode_bounded_base64(b64)?
        } else {
            let (_, body) = rest.split_once(',')?;
            if body.len() > crate::svg_compat::MAX_SVG_BYTES * 3 {
                return None;
            }
            let mut bytes = Vec::with_capacity(body.len().min(crate::svg_compat::MAX_SVG_BYTES));
            let raw = body.as_bytes();
            let mut i = 0;
            while i < raw.len() {
                if bytes.len() >= crate::svg_compat::MAX_SVG_BYTES {
                    return None;
                }
                if raw[i] == b'%'
                    && i + 2 < raw.len()
                    && let Ok(hex) = std::str::from_utf8(&raw[i + 1..i + 3])
                    && let Ok(val) = u8::from_str_radix(hex, 16)
                {
                    bytes.push(val);
                    i += 3;
                    continue;
                }
                bytes.push(raw[i]);
                i += 1;
            }
            bytes
        };
        if bytes.len() > crate::svg_compat::MAX_SVG_BYTES
            || bytes.starts_with(&[0x1f, 0x8b])
            || std::str::from_utf8(&bytes).is_err()
        {
            return None;
        }
        return Some(DecodedImageData::Svg(bytes));
    }
    let (format, b64) = if let Some(rest) = trimmed.strip_prefix("data:image/png;base64,") {
        (ImageFormat::Png, rest)
    } else if let Some(rest) = trimmed
        .strip_prefix("data:image/jpeg;base64,")
        .or_else(|| trimmed.strip_prefix("data:image/jpg;base64,"))
    {
        (ImageFormat::Jpeg, rest)
    } else {
        let rest = trimmed.strip_prefix("data:image/webp;base64,")?;
        (ImageFormat::Webp, rest)
    };
    let data = decode_bounded_base64(b64)?;
    let (w, h) = detect_raster_dimensions(&data, format)?;
    if !crate::svg_compat::validate_raster_dimensions(w, h) {
        return None;
    }
    Some(DecodedImageData::Raster(data, format))
}

/// Resolve a CSS `line-height` string into a multiplier relative to `font_size_pt`.
pub(in crate::layout) fn resolve_line_height_mult(
    raw: Option<&str>,
    font_size_pt: f32,
    default_mult: f32,
) -> f32 {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_mult;
    };
    if val.eq_ignore_ascii_case("normal") {
        return default_mult;
    }
    let fs = font_size_pt.max(1.0);
    if let Ok(unitless) = val.parse::<f32>()
        && unitless.is_finite()
        && unitless > 0.0
    {
        return unitless.clamp(0.95, 3.5);
    }
    if let Some(lp) = parse_length_percentage(val)
        && let Some(pt) = lp.to_pt(fs, 12.0, Some(fs))
        && pt.is_finite()
        && pt > 0.0
    {
        return (pt / fs).clamp(0.95, 3.5);
    }
    default_mult
}

/// Extract intrinsic pixel `(width, height)` from PNG, JPEG, or WebP headers without extra crates.
pub(in crate::layout) fn detect_raster_dimensions(
    data: &[u8],
    format: ImageFormat,
) -> Option<(u32, u32)> {
    crate::util::image_probe::detect_raster_dimensions(data, format)
}

/// Shared SVG font database handle (`()` when built without the `svg` feature).
#[cfg(feature = "svg")]
pub(in crate::layout) type SvgFontDb = std::sync::Arc<usvg::fontdb::Database>;

/// Shared SVG font database handle (`()` when built without the `svg` feature).
#[cfg(not(feature = "svg"))]
pub(in crate::layout) type SvgFontDb = ();

/// Measure intrinsic `(width, height)` of an SVG document in `pt`.
#[cfg(feature = "svg")]
pub(in crate::layout) fn measure_svg_intrinsic_size(
    bytes: &[u8],
    fontdb: &SvgFontDb,
    fallback: (f32, f32),
) -> (f32, f32) {
    crate::svg_compat::parse_hardened_svg_tree(bytes, fontdb.clone())
        .map(|t| (t.size().width().max(1.0), t.size().height().max(1.0)))
        .unwrap_or(fallback)
}

/// Measure intrinsic `(width, height)` of an SVG document in `pt` (no-`svg` fallback).
#[cfg(not(feature = "svg"))]
pub(in crate::layout) fn measure_svg_intrinsic_size(
    _bytes: &[u8],
    _fontdb: &SvgFontDb,
    fallback: (f32, f32),
) -> (f32, f32) {
    fallback
}
