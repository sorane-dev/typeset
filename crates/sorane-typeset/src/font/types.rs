// SPDX-License-Identifier: MIT OR Apache-2.0

//! Public font descriptors, OpenType feature/variation parsers, CSS `@font-face` helpers,
//! and shaped glyph output types.

use std::{collections::HashSet, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde::Serialize;
use skrifa::{FontRef, MetadataProvider, string::StringId};

/// Opaque face index into a [`crate::font::FontBundle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct FontId(pub usize);

/// An OpenType feature tag and integer value (e.g., `"palt" 1`, `"liga" 0`, `"jp04" 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct OpenTypeFeature {
    /// Four-byte ASCII OpenType feature tag (e.g. `*b"palt"`, `*b"tnum"`).
    pub tag: [u8; 4],
    /// Feature value (`0` disables, `1` enables, `>= 1` selects alternate index).
    pub value: u32,
}

impl OpenTypeFeature {
    /// Create a feature from a 4-byte ASCII OpenType tag and integer value.
    pub const fn new(tag: [u8; 4], value: u32) -> Self {
        Self { tag, value }
    }

    /// Parse a 4-character printable ASCII OpenType tag string with value.
    pub fn from_tag_str(tag: &str, value: u32) -> Option<Self> {
        let b = tag.as_bytes();
        if b.len() != 4 || !b.iter().all(|c| (0x20..=0x7E).contains(c)) {
            return None;
        }
        Some(Self {
            tag: [b[0], b[1], b[2], b[3]],
            value,
        })
    }
}

/// Canonicalize a slice of OpenType features into deterministic sorted order (last tag wins).
pub fn canonicalize_features(features: &[OpenTypeFeature]) -> Vec<OpenTypeFeature> {
    const MAX_CANONICAL_FEATURES: usize = 64;
    if features.is_empty() {
        return Vec::new();
    }
    let mut indexed: Vec<([u8; 4], usize, u32)> = features
        .iter()
        .enumerate()
        .map(|(idx, f)| (f.tag, idx, f.value))
        .collect();
    indexed.sort_unstable_by_key(|&(tag, idx, _)| (tag, idx));
    let mut out: Vec<OpenTypeFeature> =
        Vec::with_capacity(indexed.len().min(MAX_CANONICAL_FEATURES));
    for (tag, _, value) in indexed {
        if let Some(last) = out.last_mut()
            && last.tag == tag
        {
            last.value = value;
        } else if out.len() < MAX_CANONICAL_FEATURES {
            out.push(OpenTypeFeature { tag, value });
        }
    }
    out
}

/// Parse a CSS `font-feature-settings` declaration value (e.g., `"palt" 1, "liga" off, 'tnum'`).
pub fn parse_font_feature_settings(raw: &str) -> Vec<OpenTypeFeature> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("normal") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for entry in trimmed.split(',') {
        let e = entry.trim();
        if e.len() < 6 {
            continue;
        }
        let quote = match e.as_bytes()[0] {
            b'"' => '"',
            b'\'' => '\'',
            _ => continue,
        };
        let rest = &e[1..];
        let Some(end_q) = rest.find(quote) else {
            continue;
        };
        let tag_str = &rest[..end_q];
        let val_str = rest[end_q + 1..].trim();
        let value = if val_str.is_empty() || val_str.eq_ignore_ascii_case("on") {
            1
        } else if val_str.eq_ignore_ascii_case("off") {
            0
        } else if let Ok(v) = val_str.parse::<u32>() {
            v
        } else {
            continue;
        };
        if let Some(feat) = OpenTypeFeature::from_tag_str(tag_str, value) {
            out.push(feat);
        }
    }
    canonicalize_features(&out)
}

/// An OpenType Variable Font axis setting (e.g., `"wght" 650`, `"opsz" 10`, `"wdth" 85`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct FontVariation {
    /// Four-byte ASCII OpenType variation axis tag (e.g. `*b"wght"`, `*b"opsz"`).
    pub tag: [u8; 4],
    /// Design-space coordinate along the axis.
    pub value: f32,
}

impl FontVariation {
    /// Create a variation setting from a 4-byte ASCII tag and coordinate value.
    pub const fn new(tag: [u8; 4], value: f32) -> Self {
        Self { tag, value }
    }

    /// Parse a 4-character printable ASCII axis tag with a finite float value.
    pub fn from_tag_str(tag: &str, value: f32) -> Option<Self> {
        let b = tag.as_bytes();
        if b.len() != 4 || !b.iter().all(|c| (0x20..=0x7E).contains(c)) || !value.is_finite() {
            return None;
        }
        Some(Self {
            tag: [b[0], b[1], b[2], b[3]],
            value,
        })
    }

    /// Return a deterministic fixed-point (`1/64`) key for hashing and caching.
    pub fn quantized_key(&self) -> ([u8; 4], i32) {
        (self.tag, (self.value * 64.0).round() as i32)
    }
}

/// Metadata for a single variation axis declared in a font's `fvar` table.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct FontAxisInfo {
    /// Four-byte OpenType axis tag (e.g. `*b"wght"`, `*b"opsz"`).
    pub tag: [u8; 4],
    /// Minimum allowed axis coordinate.
    pub min_value: f32,
    /// Default axis coordinate.
    pub default_value: f32,
    /// Maximum allowed axis coordinate.
    pub max_value: f32,
}

/// Canonicalize a slice of OpenType variation settings into deterministic tag-sorted order
/// (last value wins for duplicate tags).
pub fn canonicalize_variations(variations: &[FontVariation]) -> Vec<FontVariation> {
    const MAX_CANONICAL_VARIATIONS: usize = 64;
    if variations.is_empty() {
        return Vec::new();
    }
    let mut indexed: Vec<([u8; 4], usize, f32)> = variations
        .iter()
        .enumerate()
        .filter(|(_, v)| v.value.is_finite())
        .map(|(idx, v)| (v.tag, idx, v.value))
        .collect();
    indexed.sort_unstable_by_key(|&(tag, idx, _)| (tag, idx));
    let mut out: Vec<FontVariation> =
        Vec::with_capacity(indexed.len().min(MAX_CANONICAL_VARIATIONS));
    for (tag, _, value) in indexed {
        if let Some(last) = out.last_mut()
            && last.tag == tag
        {
            last.value = value;
        } else if out.len() < MAX_CANONICAL_VARIATIONS {
            out.push(FontVariation { tag, value });
        }
    }
    out
}

/// Parse a CSS `font-variation-settings` declaration value (e.g., `"wght" 650, 'opsz' 14`).
pub fn parse_font_variation_settings(raw: &str) -> Vec<FontVariation> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("normal") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for entry in trimmed.split(',') {
        let e = entry.trim();
        if e.len() < 7 {
            continue;
        }
        let quote = match e.as_bytes()[0] {
            b'"' => '"',
            b'\'' => '\'',
            _ => continue,
        };
        let rest = &e[1..];
        let Some(end_q) = rest.find(quote) else {
            continue;
        };
        let tag_str = &rest[..end_q];
        let val_str = rest[end_q + 1..].trim();
        if let Ok(val) = val_str.parse::<f32>()
            && let Some(var) = FontVariation::from_tag_str(tag_str, val)
        {
            out.push(var);
        }
    }
    canonicalize_variations(&out)
}

/// Parse a CSS `@font-face` `unicode-range` descriptor (e.g., `U+0025-00FF, U+4??, U+26`).
pub fn parse_unicode_range(raw: &str) -> Vec<(u32, u32)> {
    const MAX_UNICODE_RANGES: usize = 1024;
    let mut out = Vec::new();
    for part in raw.split(',').take(MAX_UNICODE_RANGES) {
        let token = part.trim();
        let Some(hex) = token
            .strip_prefix("U+")
            .or_else(|| token.strip_prefix("u+"))
        else {
            continue;
        };
        if hex.is_empty() {
            continue;
        }
        if let Some((start_s, end_s)) = hex.split_once('-') {
            if start_s.is_empty()
                || end_s.is_empty()
                || start_s.len() > 6
                || end_s.len() > 6
                || start_s.contains('?')
                || end_s.contains('?')
            {
                continue;
            }
            if let (Ok(lo), Ok(hi)) = (
                u32::from_str_radix(start_s, 16),
                u32::from_str_radix(end_s, 16),
            ) && lo <= hi
                && lo <= 0x10_FFFF
            {
                out.push((lo, hi.min(0x10_FFFF)));
            }
        } else if hex.contains('?') {
            if hex.len() > 6 {
                continue;
            }
            let prefix = hex.trim_end_matches('?');
            let wildcards = hex.len() - prefix.len();
            if wildcards == 0 || prefix.contains('?') {
                continue;
            }
            let lo_str = format!("{prefix}{}", "0".repeat(wildcards));
            let hi_str = format!("{prefix}{}", "F".repeat(wildcards));
            if let (Ok(lo), Ok(hi)) = (
                u32::from_str_radix(&lo_str, 16),
                u32::from_str_radix(&hi_str, 16),
            ) && lo <= hi
                && lo <= 0x10_FFFF
            {
                out.push((lo, hi.min(0x10_FFFF)));
            }
        } else if hex.len() <= 6
            && let Ok(cp) = u32::from_str_radix(hex, 16)
            && cp <= 0x10_FFFF
        {
            out.push((cp, cp));
        }
    }
    normalize_unicode_ranges(out)
}

pub(super) fn normalize_unicode_ranges(mut ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    const MAX_UNICODE_RANGES: usize = 1024;
    ranges.retain(|&(lo, hi)| lo <= hi && lo <= 0x10_FFFF);
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_unstable_by_key(|&(lo, hi)| (lo, hi));
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len().min(MAX_UNICODE_RANGES));
    for (lo, hi) in ranges {
        let hi = hi.min(0x10_FFFF);
        if let Some(last) = merged.last_mut()
            && lo <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(hi);
        } else if merged.len() < MAX_UNICODE_RANGES {
            merged.push((lo, hi));
        }
    }
    merged
}

/// Typographic role for font selection within a [`crate::font::FontBundle`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum FontRole {
    /// Default body sans/serif face.
    Regular,
    /// Bold weight face.
    Bold,
    /// Italic/oblique face.
    Italic,
    /// Bold italic/oblique face.
    BoldItalic,
    /// Monospace face for code blocks and inline code.
    Mono,
    /// CJK fallback face for Japanese/East Asian glyphs.
    CjkFallback,
}

impl FontRole {
    /// Parse a case-insensitive font role name (`regular`, `bold`, `italic`, `bold-italic`,
    /// `mono`, or `cjk-fallback`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "regular" => Ok(Self::Regular),
            "bold" => Ok(Self::Bold),
            "italic" => Ok(Self::Italic),
            "bold-italic" | "bold_italic" | "bolditalic" => Ok(Self::BoldItalic),
            "mono" | "monospace" => Ok(Self::Mono),
            "cjk" | "cjk-fallback" | "cjk_fallback" => Ok(Self::CjkFallback),
            other => Err(format!(
                "unknown font role {other:?}; expected regular, bold, italic, bold-italic, mono, or cjk-fallback"
            )),
        }
    }
}

impl std::str::FromStr for FontRole {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Scaled vertical font metrics in typographic points (`pt`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct FontMetrics {
    /// Ascent above baseline (`pt`, positive).
    pub ascent_pt: f32,
    /// Descent below baseline (`pt`, positive).
    pub descent_pt: f32,
    /// Recommended single-line height (`pt`).
    pub line_height_pt: f32,
}

/// A single shaped glyph with both point-scaled and cluster metadata.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShapedGlyph {
    /// OpenType glyph identifier.
    pub glyph_id: u32,
    /// UTF-8 byte offset cluster index inside the shaped text string.
    pub cluster: u32,
    /// Horizontal advance in points (`pt`).
    pub x_advance_pt: f32,
    /// Vertical advance in points (`pt`).
    pub y_advance_pt: f32,
    /// Horizontal placement offset in points (`pt`).
    pub x_offset_pt: f32,
    /// Vertical placement offset in points (`pt`).
    pub y_offset_pt: f32,
}

/// Output of shaping a font-homogeneous UTF-8 text run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShapedGlyphRun {
    /// Font face used to shape this run.
    pub font_id: FontId,
    /// Shaped glyph sequence in visual order.
    pub glyphs: Vec<ShapedGlyph>,
    /// Total horizontal advance width in points (`pt`).
    pub advance_pt: f32,
}

/// One explicitly registered font face stored in memory.
#[derive(Clone)]
pub struct FontFaceEntry {
    /// Assigned font role.
    pub role: FontRole,
    /// Explicit normalized CSS `font-family` name when registered via `add_named_font` or `@font-face`.
    pub family: Option<String>,
    /// Additional normalized family aliases registered via `add_family_alias`.
    pub aliases: Vec<String>,
    /// Normalized family names extracted deterministically from OpenType `name` records.
    pub open_type_families: Vec<String>,
    /// Optional CSS `@font-face` `unicode-range` inclusive intervals (empty means all codepoints).
    pub unicode_ranges: Vec<(u32, u32)>,
    /// Numeric font weight (`100..=900`).
    pub weight: u16,
    /// Whether this face represents an italic or oblique style.
    pub italic: bool,
    /// Raw TTF/OTF/TTC font bytes (decoded from WOFF/WOFF2 if supplied in those containers).
    pub data: Arc<Vec<u8>>,
    /// Collection face index (`0` for standalone fonts).
    pub face_index: u32,
    /// OpenType units per em (`head.unitsPerEm`).
    pub units_per_em: f32,
    /// Normalized ascent (`ascent / units_per_em`, positive).
    pub ascent_em: f32,
    /// Normalized descent (`descent / units_per_em`, positive).
    pub descent_em: f32,
    /// Declared OpenType Variable Font (`fvar`) axes, if any.
    pub axes: Vec<FontAxisInfo>,
}

impl FontFaceEntry {
    /// Return whether `ch` is allowed by this face's `unicode-range` (always true when empty).
    pub fn allows_char(&self, ch: char) -> bool {
        if self.unicode_ranges.is_empty() {
            return true;
        }
        let cp = ch as u32;
        let idx = self.unicode_ranges.partition_point(|&(lo, _)| lo <= cp);
        idx > 0 && cp <= self.unicode_ranges[idx - 1].1
    }

    /// Return whether this face natively supports the requested `bold` style, accounting for
    /// OpenType Variable Font (`fvar`) `wght` axis bounds.
    pub fn supports_bold_style(&self, bold: bool) -> bool {
        if let Some(ax) = self.axes.iter().find(|a| &a.tag == b"wght") {
            if bold {
                return ax.max_value >= 600.0 && ax.min_value <= 700.0;
            }
            return ax.min_value <= 500.0 && ax.max_value >= 400.0;
        }
        (self.weight >= 600) == bold
    }
}

/// CSS Fonts 5 `@font-face` metric & composite-font descriptors (`size-adjust`,
/// `ascent-override`, `descent-override`, `line-gap-override`, `-sorane-baseline-shift`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct FontFaceMetricsOverride {
    /// Multiplier applied to nominal CSS `font-size` (`size-adjust: 92%` -> `0.92`, default `1.0`).
    pub size_adjust: f32,
    /// Optional explicit ascent override in `em` units (`ascent-override: 88%` -> `Some(0.88)`).
    pub ascent_override_em: Option<f32>,
    /// Optional explicit descent override in `em` units (`descent-override: 12%` -> `Some(0.12)`).
    pub descent_override_em: Option<f32>,
    /// Optional explicit line-gap override in `em` units (`line-gap-override: 0%` -> `Some(0.0)`).
    pub line_gap_override_em: Option<f32>,
    /// Optional vertical baseline shift in nominal `em` units (`-sorane-baseline-shift: 0.04em`
    /// raises glyphs relative to the alphabetic baseline; negative lowers).
    pub baseline_shift_em: f32,
}

impl Default for FontFaceMetricsOverride {
    fn default() -> Self {
        Self {
            size_adjust: 1.0,
            ascent_override_em: None,
            descent_override_em: None,
            line_gap_override_em: None,
            baseline_shift_em: 0.0,
        }
    }
}

/// Normalize a CSS `font-family` name by trimming, stripping matching quotes,
/// collapsing internal ASCII whitespace, and lowercasing ASCII characters.
pub fn normalize_font_family_name(raw: &str) -> String {
    let mut s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s = &s[1..s.len() - 1];
    }
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.trim().chars() {
        if ch.is_ascii_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_ws = false;
        }
    }
    out
}

/// Parse a CSS comma-separated `font-family` declaration into normalized names.
pub fn parse_font_family_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
                buf.push(ch);
            }
            Some(_) => buf.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                buf.push(ch);
            }
            None if ch == ',' => {
                let norm = normalize_font_family_name(&buf);
                if !norm.is_empty() {
                    out.push(norm);
                }
                buf.clear();
            }
            None => buf.push(ch),
        }
    }
    let norm = normalize_font_family_name(&buf);
    if !norm.is_empty() {
        out.push(norm);
    }
    out
}

pub(super) fn is_generic_family_keyword(name: &str) -> bool {
    matches!(
        name,
        "sans-serif"
            | "serif"
            | "monospace"
            | "system-ui"
            | "ui-sans-serif"
            | "ui-serif"
            | "ui-monospace"
            | "cursive"
            | "fantasy"
    )
}

pub(super) fn extract_opentype_families(font_ref: &FontRef<'_>) -> Vec<String> {
    const MAX_OPENTYPE_FAMILIES: usize = 64;
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for id in [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME] {
        for s in font_ref.localized_strings(id).take(256) {
            let norm = normalize_font_family_name(&s.to_string());
            if !norm.is_empty() && seen.insert(norm.clone()) {
                out.push(norm);
                if out.len() >= MAX_OPENTYPE_FAMILIES {
                    return out;
                }
            }
        }
    }
    out
}

pub(super) fn role_default_style(role: FontRole) -> (u16, bool) {
    match role {
        FontRole::Bold => (700, false),
        FontRole::Italic => (400, true),
        FontRole::BoldItalic => (700, true),
        FontRole::Regular | FontRole::Mono | FontRole::CjkFallback => (400, false),
    }
}

/// Maximum decoded byte size accepted for a single font container (256 MiB, accommodating
/// large pan-CJK Super OTC / Variable Font collections such as Bunsen Mincho VF OTC).
pub(crate) const MAX_FONT_DATA_BYTES: usize = 256 * 1024 * 1024;
/// Maximum decoded byte size accepted for an untrusted inline CSS `@font-face` `data:` URI (32 MiB).
pub(super) const MAX_FONT_FACE_DATA_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_FONT_FACE_RULES: usize = 64;
pub(super) const MAX_FONT_FACE_TOTAL_BYTES: usize = 64 * 1024 * 1024;
/// Maximum base64 character length corresponding to `MAX_FONT_FACE_DATA_BYTES`.
const MAX_FONT_BASE64_LEN: usize = (MAX_FONT_FACE_DATA_BYTES / 3 + 2) * 4;

pub(crate) fn parse_css_font_weight(raw: &str) -> u16 {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "bold" | "bolder" => 700,
        "normal" | "lighter" | "" => 400,
        other => other.parse::<u16>().unwrap_or(400).clamp(100, 900),
    }
}

pub(super) fn parse_css_font_style_italic(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("italic") || lower.starts_with("oblique")
}

/// Parse a CSS percentage descriptor (`92%` -> `0.92`; `"normal"` -> `None`).
pub(super) fn parse_css_percentage_ratio(raw: &str) -> Option<f32> {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("normal") {
        return None;
    }
    let num_str = t.strip_suffix('%')?.trim();
    let v = num_str.parse::<f32>().ok()?;
    if v.is_finite() && v >= 0.0 {
        Some(v / 100.0)
    } else {
        None
    }
}

/// Parse a CSS `@font-face` `-sorane-baseline-shift` value (`0.05em`, `-4%`, `0`) into `em` units.
pub(super) fn parse_css_baseline_shift_em(raw: &str) -> Option<f32> {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("normal") || t.eq_ignore_ascii_case("baseline") {
        return Some(0.0);
    }
    let lower = t.to_ascii_lowercase();
    let em = if let Some(s) = lower.strip_suffix("em") {
        s.trim().parse::<f32>().ok()?
    } else if let Some(s) = lower.strip_suffix('%') {
        s.trim().parse::<f32>().ok()? / 100.0
    } else if lower == "0" || lower == "+0" || lower == "-0" {
        0.0
    } else {
        return None;
    };
    em.is_finite().then(|| em.clamp(-1.0, 1.0))
}

/// Extract the first `url(data:...;base64,...)` payload and any `local(...)` names from a CSS `src` descriptor.
pub(super) fn parse_font_face_src(src: &str) -> (Option<Vec<u8>>, Vec<String>) {
    let mut bytes_out = None;
    let mut locals = Vec::new();
    let lower = src.to_ascii_lowercase();
    let mut pos = 0usize;

    while pos < lower.len() {
        let rem = &lower[pos..];
        let next_url = rem.find("url(");
        let next_local = rem.find("local(");
        match (next_url, next_local) {
            (Some(u), l) if l.is_none_or(|lv| u < lv) => {
                let start = pos + u + 4;
                if let Some(end_rel) = src[start..].find(')') {
                    let inner = src[start..start + end_rel].trim();
                    let inner = inner
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                        .unwrap_or(inner)
                        .trim();
                    let inner_lower = inner.to_ascii_lowercase();
                    if bytes_out.is_none()
                        && inner_lower.starts_with("data:")
                        && let Some(b64_idx) = inner_lower.find(";base64,")
                    {
                        let b64_raw = &inner[b64_idx + ";base64,".len()..];
                        if b64_raw.len() <= MAX_FONT_BASE64_LEN + MAX_FONT_BASE64_LEN / 16 {
                            let cleaned: String = b64_raw
                                .chars()
                                .filter(|c| !c.is_ascii_whitespace())
                                .collect();
                            if cleaned.len() <= MAX_FONT_BASE64_LEN
                                && let Ok(decoded) = BASE64_STANDARD.decode(cleaned)
                                && decoded.len() <= MAX_FONT_FACE_DATA_BYTES
                            {
                                bytes_out = Some(decoded);
                            }
                        }
                    }
                    pos = start + end_rel + 1;
                } else {
                    break;
                }
            }
            (_, Some(l)) => {
                let start = pos + l + 6;
                if let Some(end_rel) = src[start..].find(')') {
                    let norm = normalize_font_family_name(&src[start..start + end_rel]);
                    if !norm.is_empty() {
                        locals.push(norm);
                    }
                    pos = start + end_rel + 1;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }

    (bytes_out, locals)
}

pub(super) fn styled_role_priority(bold: bool, italic: bool, mono: bool) -> &'static [FontRole] {
    if mono {
        &[FontRole::Mono, FontRole::Regular, FontRole::CjkFallback]
    } else if bold && italic {
        &[
            FontRole::BoldItalic,
            FontRole::Bold,
            FontRole::Italic,
            FontRole::Regular,
            FontRole::CjkFallback,
        ]
    } else if bold {
        &[FontRole::Bold, FontRole::Regular, FontRole::CjkFallback]
    } else if italic {
        &[FontRole::Italic, FontRole::Regular, FontRole::CjkFallback]
    } else {
        &[FontRole::Regular, FontRole::CjkFallback]
    }
}
