// SPDX-License-Identifier: MIT OR Apache-2.0

//! Explicit, deterministic font bundle and `harfrust` text shaping (zero system font scanning).

use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::{Arc, Mutex},
};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde::Serialize;
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
    raw::{FileRef, TableProvider as _},
    string::StringId,
};

use crate::{TypesetError, css::Stylesheet};

/// Opaque index into [`FontBundle::faces`].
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

fn normalize_unicode_ranges(mut ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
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

/// Typographic role for font selection within a [`FontBundle`].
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

/// Maximum memoized shaped runs kept in [`FontBundle`]'s deterministic cache.
const MAX_SHAPE_CACHE_ENTRIES: usize = 32_768;
/// Maximum memoized charmap lookups kept in [`FontBundle`]'s deterministic cache.
const MAX_CHARMAP_CACHE_ENTRIES: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ShapeCacheKey {
    font_id: FontId,
    vertical: bool,
    rtl: bool,
    lang: Option<String>,
    features: Vec<OpenTypeFeature>,
    variations: Vec<([u8; 4], i32)>,
    text: String,
}

#[derive(Debug, Clone, Copy)]
struct CachedRawGlyph {
    glyph_id: u32,
    cluster: u32,
    x_advance: i32,
    y_advance: i32,
    x_offset: i32,
    y_offset: i32,
}

type SimpleShapeMap = HashMap<String, Arc<[CachedRawGlyph]>>;
type SimpleShapeLangBuckets = HashMap<Option<String>, SimpleShapeMap>;

/// Maximum text byte length eligible for memoization in `FontCache` to bound memory.
const MAX_CACHED_SHAPE_TEXT_BYTES: usize = 4096;

type CachedFontTable = Option<Arc<dyn std::any::Any + Send + Sync>>;

#[derive(Default)]
struct FontCache {
    charmap: HashMap<(usize, char), Option<u32>>,
    ivs: HashMap<(usize, char, char), bool>,
    vert_sub: HashMap<(usize, char), bool>,
    shapes: HashMap<ShapeCacheKey, Arc<[CachedRawGlyph]>>,
    simple_shapes: HashMap<(FontId, u8), SimpleShapeLangBuckets>,
    table_cache: HashMap<(usize, std::any::TypeId), CachedFontTable>,
    simple_shape_count: usize,
    shape_hits: usize,
    shape_misses: usize,
}

impl FontCache {
    fn clear(&mut self) {
        self.charmap.clear();
        self.ivs.clear();
        self.vert_sub.clear();
        self.shapes.clear();
        self.simple_shapes.clear();
        self.table_cache.clear();
        self.simple_shape_count = 0;
    }
}

fn compute_ascii_coverage(font_ref: &FontRef<'_>, unicode_ranges: &[(u32, u32)]) -> u128 {
    let charmap = font_ref.charmap();
    let mut mask = 0u128;
    for cp in 0u32..128u32 {
        let allowed = unicode_ranges.is_empty()
            || unicode_ranges.iter().any(|&(lo, hi)| cp >= lo && cp <= hi);
        if allowed && charmap.map(cp).is_some() {
            mask |= 1u128 << cp;
        }
    }
    mask
}

fn compute_central_baseline_offset_em(
    font_ref: &FontRef<'_>,
    upem: f32,
    ascent_em: f32,
    descent_em: f32,
) -> f32 {
    use skrifa::raw::TableProvider as _;
    let fallback = ((ascent_em - descent_em) * 0.5).clamp(0.15, 0.55);

    // Priority 1: OpenType `BASE` table HorizAxis (`icft`/`icfb`/`ideo`) per JLREQ §3.2.1.
    if let Ok(base) = font_ref.base()
        && let Some(Ok(axis)) = base.horiz_axis()
        && let Some(Ok(tag_list)) = axis.base_tag_list()
        && let Ok(script_list) = axis.base_script_list()
    {
        let tags = tag_list.baseline_tags();
        let records = script_list.base_script_records();
        let preferred = [b"DFLT", b"latn", b"hani", b"kana"];
        let chosen = preferred
            .iter()
            .find_map(|&want| {
                records
                    .iter()
                    .find(|rec| rec.base_script_tag().to_be_bytes() == *want)
            })
            .or_else(|| records.first());
        if let Some(rec) = chosen
            && let Ok(script) = rec.base_script(script_list.offset_data())
            && let Some(Ok(values)) = script.base_values()
        {
            let mut icft: Option<f32> = None;
            let mut icfb: Option<f32> = None;
            let mut ideo: Option<f32> = None;
            let coords = values.base_coords();
            for (tag, coord_res) in tags.iter().zip(coords.iter()) {
                if let Ok(coord) = coord_res {
                    let v = f32::from(coord.coordinate());
                    match &tag.get().to_be_bytes() {
                        b"icft" => icft = Some(v),
                        b"icfb" => icfb = Some(v),
                        b"ideo" => ideo = Some(v),
                        _ => {}
                    }
                }
            }
            if let (Some(top), Some(bot)) = (icft, icfb) {
                return (((top + bot) * 0.5) / upem).clamp(0.15, 0.55);
            }
            if let Some(id_bot) = ideo {
                return ((id_bot + 0.5 * upem) / upem).clamp(0.15, 0.55);
            }
            if let Some(bot) = icfb {
                return ((bot + 0.5 * upem) / upem).clamp(0.15, 0.55);
            }
        }
    }

    // Priority 2: OpenType `OS/2` typographic ascender/descender or cap height (CSS Writing Modes §4.2).
    if let Ok(os2) = font_ref.os2() {
        let typo_asc = f32::from(os2.s_typo_ascender());
        let typo_desc = f32::from(os2.s_typo_descender());
        if typo_asc > 0.0 {
            return (((typo_asc + typo_desc) * 0.5) / upem).clamp(0.15, 0.55);
        }
        if let Some(cap) = os2.s_cap_height()
            && cap > 0
        {
            return ((f32::from(cap) * 0.5) / upem).clamp(0.15, 0.55);
        }
    }

    fallback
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

/// Deterministic font registry that never inspects host system fonts.
#[derive(Default)]
pub struct FontBundle {
    faces: Vec<FontFaceEntry>,
    hr_fonts: Vec<harfrust::Font>,
    ascii_coverage: Vec<u128>,
    central_baseline_offsets_em: Vec<f32>,
    face_overrides: Vec<FontFaceMetricsOverride>,
    has_colr: Vec<bool>,
    cache: Mutex<FontCache>,
}

impl Clone for FontBundle {
    fn clone(&self) -> Self {
        Self {
            faces: self.faces.clone(),
            hr_fonts: self.hr_fonts.clone(),
            ascii_coverage: self.ascii_coverage.clone(),
            central_baseline_offsets_em: self.central_baseline_offsets_em.clone(),
            face_overrides: self.face_overrides.clone(),
            has_colr: self.has_colr.clone(),
            cache: Mutex::new(FontCache::default()),
        }
    }
}

/// Reusable shaping session borrowing a [`FontBundle`] with lazily pre-parsed
/// `harfrust::ShaperFont` and `skrifa::FontRef` handles so repeated cache misses avoid
/// re-parsing SFNT table directories.
pub struct ShapingSession<'a> {
    bundle: &'a FontBundle,
    hr_shapers: Vec<Option<harfrust::ShaperFont<'a, 'a>>>,
    sk_refs: Vec<Option<FontRef<'a>>>,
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

fn is_generic_family_keyword(name: &str) -> bool {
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

fn extract_opentype_families(font_ref: &FontRef<'_>) -> Vec<String> {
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

fn role_default_style(role: FontRole) -> (u16, bool) {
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
const MAX_FONT_FACE_DATA_BYTES: usize = 32 * 1024 * 1024;
const MAX_FONT_FACE_RULES: usize = 64;
const MAX_FONT_FACE_TOTAL_BYTES: usize = 64 * 1024 * 1024;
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

fn parse_css_font_style_italic(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("italic") || lower.starts_with("oblique")
}

/// Parse a CSS percentage descriptor (`92%` -> `0.92`; `"normal"` -> `None`).
fn parse_css_percentage_ratio(raw: &str) -> Option<f32> {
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
fn parse_css_baseline_shift_em(raw: &str) -> Option<f32> {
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
fn parse_font_face_src(src: &str) -> (Option<Vec<u8>>, Vec<String>) {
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

fn styled_role_priority(bold: bool, italic: bool, mono: bool) -> &'static [FontRole] {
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

/// Maximum faces permitted in a single TTC/OTC font collection.
const MAX_COLLECTION_FACES: u32 = 256;
/// Maximum OpenType tables permitted in a WOFF1 container.
const MAX_WOFF1_TABLES: usize = 512;

fn decode_font_container(bytes: Vec<u8>) -> Result<Vec<u8>, TypesetError> {
    decode_font_container_bounded(bytes, MAX_FONT_DATA_BYTES)
}

fn validate_woff1_directory(bytes: &[u8], max_output_bytes: usize) -> Result<usize, TypesetError> {
    // WOFF1 header is 44 bytes:
    // [0..4] signature "wOFF", [12..14] numTables, [16..20] totalSfntSize.
    if bytes.len() < 44 {
        return Err(TypesetError::FontLoad("truncated WOFF header".to_owned()));
    }
    let total_sfnt_size = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
    if total_sfnt_size == 0 || total_sfnt_size > max_output_bytes {
        return Err(TypesetError::FontLoad(format!(
            "WOFF declared totalSfntSize ({total_sfnt_size}) exceeds limit"
        )));
    }
    let num_tables = usize::from(u16::from_be_bytes([bytes[12], bytes[13]]));
    if num_tables == 0 || num_tables > MAX_WOFF1_TABLES {
        return Err(TypesetError::FontLoad(format!(
            "invalid WOFF table count ({num_tables})"
        )));
    }
    let dir_end = 44usize
        .checked_add(num_tables.saturating_mul(20))
        .ok_or_else(|| TypesetError::FontLoad("WOFF table directory overflow".to_owned()))?;
    if dir_end > bytes.len() {
        return Err(TypesetError::FontLoad(
            "truncated WOFF table directory".to_owned(),
        ));
    }
    let mut sum_sfnt = 12usize
        .checked_add(num_tables.saturating_mul(16))
        .ok_or_else(|| TypesetError::FontLoad("WOFF SFNT size overflow".to_owned()))?;
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(num_tables);
    for idx in 0..num_tables {
        let base = 44 + idx * 20;
        let offset = u32::from_be_bytes([
            bytes[base + 4],
            bytes[base + 5],
            bytes[base + 6],
            bytes[base + 7],
        ]) as usize;
        let comp_len = u32::from_be_bytes([
            bytes[base + 8],
            bytes[base + 9],
            bytes[base + 10],
            bytes[base + 11],
        ]) as usize;
        let orig_len = u32::from_be_bytes([
            bytes[base + 12],
            bytes[base + 13],
            bytes[base + 14],
            bytes[base + 15],
        ]) as usize;
        if comp_len > orig_len || orig_len > max_output_bytes {
            return Err(TypesetError::FontLoad(
                "invalid WOFF table lengths (exceeds limit)".to_owned(),
            ));
        }
        let end = offset
            .checked_add(comp_len)
            .ok_or_else(|| TypesetError::FontLoad("WOFF table offset overflow".to_owned()))?;
        if offset < dir_end || end > bytes.len() {
            return Err(TypesetError::FontLoad(
                "WOFF table slice out of bounds".to_owned(),
            ));
        }
        let padded_orig = orig_len
            .checked_add((4 - (orig_len % 4)) % 4)
            .ok_or_else(|| TypesetError::FontLoad("WOFF table origLength overflow".to_owned()))?;
        sum_sfnt = sum_sfnt
            .checked_add(padded_orig)
            .ok_or_else(|| TypesetError::FontLoad("WOFF total SFNT size overflow".to_owned()))?;
        if sum_sfnt > max_output_bytes {
            return Err(TypesetError::FontLoad(format!(
                "WOFF table directory uncompressed size ({sum_sfnt}) exceeds limit"
            )));
        }
        if comp_len > 0 {
            ranges.push((offset, end));
        }
    }
    if sum_sfnt != total_sfnt_size {
        return Err(TypesetError::FontLoad(format!(
            "WOFF totalSfntSize mismatch (header={total_sfnt_size}, directory={sum_sfnt})"
        )));
    }
    ranges.sort_unstable_by_key(|&(start, end)| (start, end));
    for win in ranges.windows(2) {
        if win[0].1 > win[1].0 {
            return Err(TypesetError::FontLoad(
                "WOFF table directory contains overlapping table ranges".to_owned(),
            ));
        }
    }
    Ok(sum_sfnt)
}

fn decode_font_container_bounded(
    bytes: Vec<u8>,
    max_output_bytes: usize,
) -> Result<Vec<u8>, TypesetError> {
    if bytes.len() > max_output_bytes {
        return Err(TypesetError::FontLoad(format!(
            "font payload exceeds {max_output_bytes} byte limit"
        )));
    }
    if bytes.starts_with(b"wOFF") {
        let expected_sfnt = validate_woff1_directory(&bytes, max_output_bytes)?;
        let mut remaining_budget = max_output_bytes;
        let decoded = wuff::decompress_woff1_with_custom_z(&bytes, &mut |compressed: &[u8],
                                                                         size_hint: usize|
         -> Result<
            Vec<u8>,
            Box<dyn std::error::Error>,
        > {
            let limit = size_hint.min(remaining_budget);
            let out = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(compressed, limit)
                .map_err(|e| format!("WOFF1 zlib decompression error: {e:?}"))?;
            if out.len() > remaining_budget {
                return Err("WOFF1 decompressed table exceeds budget".into());
            }
            remaining_budget -= out.len();
            Ok(out)
        })
        .map_err(|e| TypesetError::FontLoad(format!("invalid WOFF font: {e:?}")))?;
        if decoded.len() > max_output_bytes || decoded.len() > expected_sfnt.saturating_add(64) {
            return Err(TypesetError::FontLoad(
                "decompressed WOFF font exceeds limit".to_owned(),
            ));
        }
        Ok(decoded)
    } else if bytes.starts_with(b"wOF2") {
        // WOFF2 header is 48 bytes; bytes[16..20] holds big-endian u32 totalSfntSize.
        if bytes.len() < 48 {
            return Err(TypesetError::FontLoad("truncated WOFF2 header".to_owned()));
        }
        let total_sfnt_size =
            u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
        if total_sfnt_size == 0 || total_sfnt_size > max_output_bytes {
            return Err(TypesetError::FontLoad(format!(
                "WOFF2 declared totalSfntSize ({total_sfnt_size}) exceeds limit"
            )));
        }
        let decoded = wuff::decompress_woff2(&bytes)
            .map_err(|e| TypesetError::FontLoad(format!("invalid WOFF2 font: {e:?}")))?;
        if decoded.len() > max_output_bytes {
            return Err(TypesetError::FontLoad(
                "decompressed WOFF2 font exceeds limit".to_owned(),
            ));
        }
        Ok(decoded)
    } else {
        Ok(bytes)
    }
}

fn validate_ttc_header_bounds(bytes: &[u8]) -> Result<u32, TypesetError> {
    if !bytes.starts_with(b"ttcf") {
        return Ok(1);
    }
    if bytes.len() < 12 {
        return Err(TypesetError::FontLoad(
            "truncated font collection header".to_owned(),
        ));
    }
    let count = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if count == 0 || count > MAX_COLLECTION_FACES {
        return Err(TypesetError::FontLoad(format!(
            "font collection face count ({count}) exceeds limit ({MAX_COLLECTION_FACES})"
        )));
    }
    let table_end = 12usize
        .checked_add((count as usize).saturating_mul(4))
        .ok_or_else(|| {
            TypesetError::FontLoad("font collection offset table overflow".to_owned())
        })?;
    if table_end > bytes.len() {
        return Err(TypesetError::FontLoad(
            "truncated font collection offset table".to_owned(),
        ));
    }
    let mut seen_offsets: HashSet<u32> = HashSet::with_capacity(count as usize);
    for idx in 0..(count as usize) {
        let base = 12 + idx * 4;
        let off = u32::from_be_bytes([
            bytes[base],
            bytes[base + 1],
            bytes[base + 2],
            bytes[base + 3],
        ]);
        if (off as usize) >= bytes.len() || !seen_offsets.insert(off) {
            return Err(TypesetError::FontLoad(
                "font collection contains invalid or aliased face offsets".to_owned(),
            ));
        }
    }
    Ok(count)
}

fn container_has_opentype_table(bytes: &[u8], tag: [u8; 4]) -> bool {
    let tag = skrifa::Tag::new(&tag);
    match FileRef::new(bytes) {
        Ok(FileRef::Font(f)) => f.data_for_tag(tag).is_some(),
        Ok(FileRef::Collection(ttc)) => {
            let count = ttc.len().min(MAX_COLLECTION_FACES);
            (0..count).any(|idx| {
                ttc.get(idx)
                    .ok()
                    .is_some_and(|f| f.data_for_tag(tag).is_some())
            })
        }
        Err(_) => false,
    }
}

fn infer_role_for_named_font(norm: &str, eff_weight: u16, italic: bool) -> FontRole {
    if norm.contains("mono") || norm.contains("code") {
        FontRole::Mono
    } else if eff_weight >= 600 && italic {
        FontRole::BoldItalic
    } else if eff_weight >= 600 {
        FontRole::Bold
    } else if italic {
        FontRole::Italic
    } else {
        FontRole::Regular
    }
}

fn collection_face_count(bytes: &[u8]) -> Result<u32, TypesetError> {
    let _ = validate_ttc_header_bounds(bytes)?;
    match FileRef::new(bytes)
        .map_err(|e| TypesetError::FontLoad(format!("invalid font file: {e}")))?
    {
        FileRef::Font(_) => Ok(1),
        FileRef::Collection(ttc) => {
            let count = ttc.len();
            if count == 0 || count > MAX_COLLECTION_FACES {
                return Err(TypesetError::FontLoad(format!(
                    "font collection face count ({count}) out of allowed range"
                )));
            }
            Ok(count)
        }
    }
}

impl FontBundle {
    /// Create an empty font bundle.
    pub fn new() -> Self {
        Self {
            faces: Vec::new(),
            hr_fonts: Vec::new(),
            ascii_coverage: Vec::new(),
            central_baseline_offsets_em: Vec::new(),
            face_overrides: Vec::new(),
            has_colr: Vec::new(),
            cache: Mutex::new(FontCache::default()),
        }
    }

    /// Return the number of registered font faces.
    pub fn len(&self) -> usize {
        self.faces.len()
    }

    /// Create a reusable [`ShapingSession`] with lazily pre-parsed `harfrust` and `skrifa` handles.
    pub fn shaping_session(&self) -> ShapingSession<'_> {
        let n = self.faces.len();
        ShapingSession {
            bundle: self,
            hr_shapers: (0..n).map(|_| None).collect(),
            sk_refs: (0..n).map(|_| None).collect(),
        }
    }

    /// Return `(shape_hits, shape_misses)` recorded by this bundle's deterministic shaping cache.
    pub fn cache_stats(&self) -> (usize, usize) {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        (cache.shape_hits, cache.shape_misses)
    }

    /// Restrict an already-registered face to explicit inclusive Unicode codepoint intervals
    /// (matching CSS `@font-face` `unicode-range`). Passing an empty slice restores full coverage.
    pub fn set_unicode_ranges(&mut self, id: FontId, ranges: Vec<(u32, u32)>) {
        let ranges = normalize_unicode_ranges(ranges);
        if let Some(entry) = self.faces.get_mut(id.0) {
            let mask = FontRef::from_index(&entry.data, entry.face_index)
                .ok()
                .map(|fr| compute_ascii_coverage(&fr, &ranges))
                .unwrap_or(0);
            entry.unicode_ranges = ranges;
            if let Some(slot) = self.ascii_coverage.get_mut(id.0) {
                *slot = mask;
            }
            if let Ok(mut cache) = self.cache.lock() {
                cache.clear();
            }
        }
    }

    /// Validate and register a TTF/OTF/TTC/WOFF/WOFF2 font face from raw bytes under a semantic [`FontRole`].
    pub fn add_font(
        &mut self,
        role: FontRole,
        bytes: Vec<u8>,
        face_index: u32,
    ) -> Result<FontId, TypesetError> {
        let (weight, italic) = role_default_style(role);
        self.push_font_entry(role, None, weight, italic, bytes, face_index)
    }

    /// Validate and register ALL faces inside a TTF/OTF/TTC/OTC/WOFF/WOFF2 font or collection
    /// under a semantic [`FontRole`], sharing a single backing [`Arc<Vec<u8>>`].
    pub fn add_font_collection(
        &mut self,
        role: FontRole,
        bytes: Vec<u8>,
    ) -> Result<Vec<FontId>, TypesetError> {
        let (weight, italic) = role_default_style(role);
        let decoded = Arc::new(decode_font_container(bytes)?);
        let count = collection_face_count(&decoded)?;
        let mut ids = Vec::with_capacity(count as usize);
        for face_index in 0..count {
            ids.push(self.push_font_entry_arc(
                role,
                None,
                weight,
                italic,
                Arc::clone(&decoded),
                face_index,
            )?);
        }
        Ok(ids)
    }

    /// Validate and register a TTF/OTF/TTC/WOFF/WOFF2 font face under an explicit CSS `font-family` name,
    /// weight (`100..=900`), and italic flag.
    pub fn add_named_font(
        &mut self,
        family: impl Into<String>,
        weight: u16,
        italic: bool,
        bytes: Vec<u8>,
        face_index: u32,
    ) -> Result<FontId, TypesetError> {
        let norm = normalize_font_family_name(&family.into());
        if norm.is_empty() {
            return Err(TypesetError::FontLoad(
                "font family name must not be empty".to_owned(),
            ));
        }
        let eff_weight = weight.clamp(100, 900);
        let role = infer_role_for_named_font(&norm, eff_weight, italic);
        self.push_font_entry(role, Some(norm), eff_weight, italic, bytes, face_index)
    }

    /// Validate and register ALL faces inside a TTF/OTF/TTC/OTC/WOFF/WOFF2 font or collection
    /// under the same explicit CSS `font-family` name in collection face order (`0..count`),
    /// sharing a single backing [`Arc<Vec<u8>>`].
    ///
    /// This enables multi-face CJK collections (such as MJ-face + GJ-face OTCs) to be queried
    /// through a single CSS `font-family` with automatic face-order glyph/IVS fallback.
    pub fn add_named_font_collection(
        &mut self,
        family: impl Into<String>,
        weight: u16,
        italic: bool,
        bytes: Vec<u8>,
    ) -> Result<Vec<FontId>, TypesetError> {
        let norm = normalize_font_family_name(&family.into());
        if norm.is_empty() {
            return Err(TypesetError::FontLoad(
                "font family name must not be empty".to_owned(),
            ));
        }
        let eff_weight = weight.clamp(100, 900);
        let role = infer_role_for_named_font(&norm, eff_weight, italic);
        let decoded = Arc::new(decode_font_container(bytes)?);
        let count = collection_face_count(&decoded)?;
        let mut ids = Vec::with_capacity(count as usize);
        for face_index in 0..count {
            ids.push(self.push_font_entry_arc(
                role,
                Some(norm.clone()),
                eff_weight,
                italic,
                Arc::clone(&decoded),
                face_index,
            )?);
        }
        Ok(ids)
    }

    /// Attach an additional normalized CSS `font-family` alias to an already-registered face.
    pub fn add_family_alias(&mut self, id: FontId, family: impl Into<String>) {
        let norm = normalize_font_family_name(&family.into());
        if norm.is_empty() {
            return;
        }
        if let Some(entry) = self.faces.get_mut(id.0)
            && !entry.aliases.contains(&norm)
        {
            entry.aliases.push(norm);
        }
    }

    /// Return a `Cow` referencing `self` directly when `stylesheet` declares no `@font-face`
    /// rules, or an augmented clone otherwise.
    pub fn effective_for_stylesheet<'a>(
        &'a self,
        stylesheet: &Stylesheet,
    ) -> std::borrow::Cow<'a, FontBundle> {
        if stylesheet.font_faces.is_empty() {
            std::borrow::Cow::Borrowed(self)
        } else {
            std::borrow::Cow::Owned(self.with_stylesheet_font_faces(stylesheet))
        }
    }

    /// Return a cloned [`FontBundle`] augmented with inline `@font-face` `data:` URI fonts and
    /// `local(...)` aliases declared in `stylesheet` (never touches host system fonts or network).
    pub fn with_stylesheet_font_faces(&self, stylesheet: &Stylesheet) -> Self {
        let mut out = self.clone();
        if stylesheet.font_faces.is_empty() {
            return out;
        }
        let mut total_font_bytes = 0usize;
        for rule in stylesheet.font_faces.iter().take(MAX_FONT_FACE_RULES) {
            let mut family_raw: Option<&str> = None;
            let mut weight = 400_u16;
            let mut italic = false;
            let mut src_raw: Option<&str> = None;
            let mut unicode_ranges: Vec<(u32, u32)> = Vec::new();
            let mut metrics_override = FontFaceMetricsOverride::default();

            for decl in &rule.declarations {
                match decl.name.to_ascii_lowercase().as_str() {
                    "font-family" => family_raw = Some(&decl.value),
                    "font-weight" => weight = parse_css_font_weight(&decl.value),
                    "font-style" => italic = parse_css_font_style_italic(&decl.value),
                    "src" => src_raw = Some(&decl.value),
                    "unicode-range" => unicode_ranges = parse_unicode_range(&decl.value),
                    "size-adjust" => {
                        if let Some(ratio) = parse_css_percentage_ratio(&decl.value)
                            && ratio > 0.0
                        {
                            metrics_override.size_adjust = ratio.clamp(0.1, 4.0);
                        }
                    }
                    "ascent-override" => {
                        metrics_override.ascent_override_em =
                            parse_css_percentage_ratio(&decl.value).map(|r| r.clamp(0.0, 3.0));
                    }
                    "descent-override" => {
                        metrics_override.descent_override_em =
                            parse_css_percentage_ratio(&decl.value).map(|r| r.clamp(0.0, 2.0));
                    }
                    "line-gap-override" => {
                        metrics_override.line_gap_override_em =
                            parse_css_percentage_ratio(&decl.value).map(|r| r.clamp(0.0, 2.0));
                    }
                    "-sorane-baseline-shift" | "baseline-shift" => {
                        if let Some(em) = parse_css_baseline_shift_em(&decl.value) {
                            metrics_override.baseline_shift_em = em;
                        }
                    }
                    _ => {}
                }
            }

            let Some(norm_family) = family_raw
                .map(normalize_font_family_name)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(src) = src_raw else {
                continue;
            };

            let (data_bytes, locals) = parse_font_face_src(src);
            if let Some(bytes) = data_bytes {
                let remaining = MAX_FONT_FACE_DATA_BYTES
                    .min(MAX_FONT_FACE_TOTAL_BYTES.saturating_sub(total_font_bytes));
                if remaining > 0
                    && let Ok(decoded) = decode_font_container_bounded(bytes, remaining)
                {
                    total_font_bytes = total_font_bytes.saturating_add(decoded.len());
                    if !container_has_opentype_table(&decoded, *b"SVG ")
                        && !container_has_opentype_table(&decoded, *b"sbix")
                        && !container_has_opentype_table(&decoded, *b"CBDT")
                        && let Ok(fid) = out.push_font_entry_arc(
                            infer_role_for_named_font(&norm_family, weight, italic),
                            Some(norm_family.clone()),
                            weight,
                            italic,
                            Arc::new(decoded),
                            0,
                        )
                    {
                        if !unicode_ranges.is_empty() {
                            out.set_unicode_ranges(fid, unicode_ranges);
                        }
                        out.set_face_metrics_override(fid, metrics_override);
                        continue;
                    }
                }
            }

            // Try matching `local(...)` strictly against faces already registered in this bundle.
            for local_name in locals {
                let mut exact_matches: Vec<usize> = Vec::new();
                let mut family_matches: Vec<usize> = Vec::new();
                for (idx, f) in out.faces.iter().enumerate() {
                    let matches = f.family.as_deref() == Some(local_name.as_str())
                        || f.aliases.iter().any(|a| a == &local_name)
                        || f.open_type_families.iter().any(|n| n == &local_name);
                    if !matches {
                        continue;
                    }
                    if (f.weight >= 600) == (weight >= 600) && f.italic == italic {
                        exact_matches.push(idx);
                    }
                    family_matches.push(idx);
                }
                let chosen = if !exact_matches.is_empty() {
                    exact_matches
                } else {
                    family_matches
                };
                if let Some(src_idx) = chosen.into_iter().next() {
                    let mut entry = out.faces[src_idx].clone();
                    let hr_font = out.hr_fonts[src_idx].clone();
                    entry.family = Some(norm_family.clone());
                    entry.aliases.clear();
                    entry.weight = weight;
                    entry.italic = italic;
                    entry.unicode_ranges = unicode_ranges.clone();
                    let mask = FontRef::from_index(&entry.data, entry.face_index)
                        .ok()
                        .map(|fr| compute_ascii_coverage(&fr, &entry.unicode_ranges))
                        .unwrap_or(0);
                    let central_off = out
                        .central_baseline_offsets_em
                        .get(src_idx)
                        .copied()
                        .unwrap_or(0.30);
                    out.faces.push(entry);
                    out.hr_fonts.push(hr_font);
                    out.ascii_coverage.push(mask);
                    out.central_baseline_offsets_em.push(central_off);
                    out.face_overrides.push(metrics_override);
                    let colr_flag = out.has_colr.get(src_idx).copied().unwrap_or(false);
                    out.has_colr.push(colr_flag);
                    break;
                }
            }
        }
        out
    }

    fn push_font_entry(
        &mut self,
        role: FontRole,
        family: Option<String>,
        weight: u16,
        italic: bool,
        bytes: Vec<u8>,
        face_index: u32,
    ) -> Result<FontId, TypesetError> {
        let bytes = Arc::new(decode_font_container(bytes)?);
        self.push_font_entry_arc(role, family, weight, italic, bytes, face_index)
    }

    fn push_font_entry_arc(
        &mut self,
        role: FontRole,
        family: Option<String>,
        weight: u16,
        italic: bool,
        data: Arc<Vec<u8>>,
        face_index: u32,
    ) -> Result<FontId, TypesetError> {
        let _ = validate_ttc_header_bounds(&data)?;
        let font_ref = FontRef::from_index(&data, face_index)
            .map_err(|e| TypesetError::FontLoad(format!("invalid font face {face_index}: {e}")))?;
        let hr_blob =
            harfrust::font::Blob::Shared(Arc::clone(&data) as Arc<dyn AsRef<[u8]> + Send + Sync>);
        let hr_font = harfrust::Font::new(hr_blob, face_index);
        if font_ref.head().is_err() || font_ref.maxp().is_err() {
            return Err(TypesetError::FontLoad(format!(
                "corrupted or incomplete font tables in face {face_index}"
            )));
        }
        let Some(hr_font) = hr_font else {
            return Err(TypesetError::FontLoad(format!(
                "corrupted or incomplete font tables in face {face_index}"
            )));
        };
        let metrics = font_ref.metrics(Size::unscaled(), LocationRef::default());
        let upem = f32::from(metrics.units_per_em).max(1.0);
        let ascent_em = (metrics.ascent / upem).max(0.5);
        let descent_em = (-metrics.descent / upem).max(0.15);
        let central_baseline_em =
            compute_central_baseline_offset_em(&font_ref, upem, ascent_em, descent_em);
        let has_colr_table = font_ref.colr().is_ok() && font_ref.cpal().is_ok();
        let open_type_families = extract_opentype_families(&font_ref);
        let ascii_mask = compute_ascii_coverage(&font_ref, &[]);
        const MAX_FVAR_AXES: usize = 64;
        let axes: Vec<FontAxisInfo> = font_ref
            .axes()
            .iter()
            .take(MAX_FVAR_AXES)
            .filter_map(|a| {
                let min_v = a.min_value();
                let def_v = a.default_value();
                let max_v = a.max_value();
                if min_v.is_finite() && def_v.is_finite() && max_v.is_finite() && min_v <= max_v {
                    Some(FontAxisInfo {
                        tag: a.tag().to_be_bytes(),
                        min_value: min_v,
                        default_value: def_v.clamp(min_v, max_v),
                        max_value: max_v,
                    })
                } else {
                    None
                }
            })
            .collect();

        let id = FontId(self.faces.len());
        self.faces.push(FontFaceEntry {
            role,
            family,
            aliases: Vec::new(),
            open_type_families,
            unicode_ranges: Vec::new(),
            weight,
            italic,
            data,
            face_index,
            units_per_em: upem,
            ascent_em,
            descent_em,
            axes,
        });
        self.hr_fonts.push(hr_font);
        self.ascii_coverage.push(ascii_mask);
        self.central_baseline_offsets_em.push(central_baseline_em);
        self.face_overrides.push(FontFaceMetricsOverride::default());
        self.has_colr.push(has_colr_table);
        Ok(id)
    }

    /// Return the declared OpenType Variable Font (`fvar`) axes for `id` (empty for static fonts).
    pub fn font_axes(&self, id: FontId) -> &[FontAxisInfo] {
        self.faces
            .get(id.0)
            .map(|e| e.axes.as_slice())
            .unwrap_or(&[])
    }

    /// Resolve effective variable font axis coordinates for `id` given font size, CSS weight,
    /// `font-optical-sizing: auto`, and explicit `font-variation-settings`.
    ///
    /// Returns an empty vector for static fonts (zero overhead and 100% compatibility).
    pub fn resolve_variations(
        &self,
        id: FontId,
        font_size_pt: f32,
        font_weight: u16,
        optical_sizing_auto: bool,
        explicit: &[FontVariation],
    ) -> Vec<FontVariation> {
        let axes = self.font_axes(id);
        if axes.is_empty() {
            return Vec::new();
        }
        let mut resolved: Vec<FontVariation> = Vec::with_capacity(explicit.len() + 2);
        // 1. Automatic `opsz` axis when `font-optical-sizing: auto` and font exposes `opsz`.
        if optical_sizing_auto
            && font_size_pt.is_finite()
            && let Some(ax) = axes.iter().find(|a| &a.tag == b"opsz")
            && ax.min_value <= ax.max_value
        {
            resolved.push(FontVariation::new(
                *b"opsz",
                font_size_pt.clamp(ax.min_value, ax.max_value),
            ));
        }
        // 2. Map CSS `font-weight` onto `wght` axis if present and different from default.
        if let Some(ax) = axes.iter().find(|a| &a.tag == b"wght")
            && ax.min_value <= ax.max_value
        {
            let w = f32::from(font_weight).clamp(ax.min_value, ax.max_value);
            if (w - ax.default_value).abs() > 0.01 {
                resolved.push(FontVariation::new(*b"wght", w));
            }
        }
        // 3. Explicit `font-variation-settings` override automatic axes (clamped to font bounds).
        for &v in explicit {
            if v.value.is_finite()
                && let Some(ax) = axes.iter().find(|a| a.tag == v.tag)
                && ax.min_value <= ax.max_value
            {
                resolved.push(FontVariation::new(
                    v.tag,
                    v.value.clamp(ax.min_value, ax.max_value),
                ));
            }
        }
        canonicalize_variations(&resolved)
    }

    /// Return whether no font faces have been registered.
    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// Return all registered font faces in registration order.
    pub fn faces(&self) -> &[FontFaceEntry] {
        &self.faces
    }

    fn cached_charmap_lookup(&self, idx: usize, ch: char) -> Option<u32> {
        let entry = self.faces.get(idx)?;
        if !entry.allows_char(ch) {
            return None;
        }
        if let Ok(cache) = self.cache.lock()
            && let Some(&mapped) = cache.charmap.get(&(idx, ch))
        {
            return mapped;
        }
        let mapped = FontRef::from_index(&entry.data, entry.face_index)
            .ok()
            .and_then(|fr| fr.charmap().map(ch))
            .map(|gid| gid.to_u32());
        if let Ok(mut cache) = self.cache.lock() {
            if cache.charmap.len() >= MAX_CHARMAP_CACHE_ENTRIES {
                cache.charmap.clear();
            }
            cache.charmap.insert((idx, ch), mapped);
        }
        mapped
    }

    fn face_covers_char(&self, idx: usize, ch: char) -> bool {
        if ch.is_ascii() {
            return self
                .ascii_coverage
                .get(idx)
                .is_some_and(|&mask| (mask & (1u128 << (ch as u32))) != 0);
        }
        self.cached_charmap_lookup(idx, ch).is_some()
    }

    /// Return whether the font face at `idx` has a Format 14 variation-selector mapping for `(base, selector)`.
    pub fn face_covers_ivs(&self, idx: usize, base: char, selector: char) -> bool {
        let Some(entry) = self.faces.get(idx) else {
            return false;
        };
        if !entry.allows_char(base) {
            return false;
        }
        if let Ok(cache) = self.cache.lock()
            && let Some(&covered) = cache.ivs.get(&(idx, base, selector))
        {
            return covered;
        }
        let covered = FontRef::from_index(&entry.data, entry.face_index)
            .ok()
            .and_then(|fr| fr.charmap().map_variant(base, selector))
            .is_some();
        if let Ok(mut cache) = self.cache.lock() {
            if cache.ivs.len() >= MAX_CHARMAP_CACHE_ENTRIES {
                cache.ivs.clear();
            }
            cache.ivs.insert((idx, base, selector), covered);
        }
        covered
    }

    /// Select the best bundled font face for a `(base, optional variation_selector)` cluster.
    pub fn select_font_for_cluster(
        &self,
        base: char,
        selector: Option<char>,
        bold: bool,
        mono: bool,
    ) -> Option<FontId> {
        self.select_font_for_cluster_styled(base, selector, bold, false, mono)
    }

    /// Select the best bundled font face for a `(base, optional variation_selector)` cluster,
    /// honoring `bold`, `italic`, and `mono` preferences.
    pub fn select_font_for_cluster_styled(
        &self,
        base: char,
        selector: Option<char>,
        bold: bool,
        italic: bool,
        mono: bool,
    ) -> Option<FontId> {
        if self.faces.is_empty() {
            return None;
        }
        if let Some(vs) = selector {
            let role_order = styled_role_priority(bold, italic, mono);
            for role in role_order {
                if let Some((idx, _)) = self
                    .faces
                    .iter()
                    .enumerate()
                    .find(|(i, f)| f.role == *role && self.face_covers_ivs(*i, base, vs))
                {
                    return Some(FontId(idx));
                }
            }
            if let Some((idx, _)) = self
                .faces
                .iter()
                .enumerate()
                .find(|(i, _)| self.face_covers_ivs(*i, base, vs))
            {
                return Some(FontId(idx));
            }
        }
        self.select_font_for_char_styled(base, bold, italic, mono)
    }

    /// Return whether the font face at `id` has a glyph mapping for `ch`.
    pub fn covers_char(&self, id: FontId, ch: char) -> bool {
        self.faces
            .get(id.0)
            .is_some_and(|_| self.face_covers_char(id.0, ch))
    }

    /// Return whether any registered font face has a glyph mapping for `ch`.
    pub fn has_any_face_covering(&self, ch: char) -> bool {
        (0..self.faces.len()).any(|i| self.face_covers_char(i, ch))
    }

    /// Compute tight `(ink_ascent_pt, ink_descent_pt)` above and below the baseline across `glyphs`.
    ///
    /// Returns `None` when the font face cannot be read or no non-empty glyph bounds are available.
    pub fn glyph_ink_bounds(
        &self,
        id: FontId,
        glyphs: &[ShapedGlyph],
        font_size_pt: f32,
    ) -> Option<(f32, f32)> {
        let (max_y, min_y) = self.glyph_ink_y_range(id, glyphs, font_size_pt)?;
        Some((max_y.max(0.0), (-min_y).max(0.0)))
    }

    /// Compute the vertical ink midpoint relative to the baseline (positive = above baseline).
    ///
    /// Used to center scaled large operators (`∑`, `∫`, `∏`, etc.) accurately on the math axis.
    pub fn glyph_vertical_center(
        &self,
        id: FontId,
        glyphs: &[ShapedGlyph],
        font_size_pt: f32,
    ) -> Option<f32> {
        let (max_y, min_y) = self.glyph_ink_y_range(id, glyphs, font_size_pt)?;
        Some((max_y + min_y) * 0.5)
    }

    fn glyph_ink_y_range(
        &self,
        id: FontId,
        glyphs: &[ShapedGlyph],
        font_size_pt: f32,
    ) -> Option<(f32, f32)> {
        if glyphs.is_empty() || !font_size_pt.is_finite() || font_size_pt <= 0.0 {
            return None;
        }
        let entry = self.faces.get(id.0)?;
        let font_ref = FontRef::from_index(&entry.data, entry.face_index).ok()?;
        let gm = font_ref.glyph_metrics(Size::new(font_size_pt), LocationRef::default());
        let mut max_y = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut found = false;
        for g in glyphs {
            if let Some(bb) = gm.bounds(skrifa::GlyphId::new(g.glyph_id))
                && (bb.x_max > bb.x_min || bb.y_max > bb.y_min)
            {
                let y_off = g.y_offset_pt;
                max_y = max_y.max(bb.y_max + y_off);
                min_y = min_y.min(bb.y_min + y_off);
                found = true;
            }
        }
        found.then_some((max_y, min_y))
    }

    /// Select the best bundled font face for `ch` given bold/monospace preferences.
    pub fn select_font_for_char(&self, ch: char, bold: bool, mono: bool) -> Option<FontId> {
        self.select_font_for_char_styled(ch, bold, false, mono)
    }

    /// Select the best bundled font face for `ch` honoring `bold`, `italic`, and `mono` preferences.
    pub fn select_font_for_char_styled(
        &self,
        ch: char,
        bold: bool,
        italic: bool,
        mono: bool,
    ) -> Option<FontId> {
        if self.faces.is_empty() {
            return None;
        }
        let priorities = styled_role_priority(bold, italic, mono);
        for role in priorities {
            if let Some((idx, _)) = self
                .faces
                .iter()
                .enumerate()
                .find(|(i, f)| f.role == *role && self.face_covers_char(*i, ch))
            {
                return Some(FontId(idx));
            }
        }

        // Any other bundled face covering `ch`.
        if let Some((idx, _)) = self
            .faces
            .iter()
            .enumerate()
            .find(|(i, _)| self.face_covers_char(*i, ch))
        {
            return Some(FontId(idx));
        }

        // Fallback to preferred role or first registered face so `.notdef` renders deterministically.
        let preferred_role = priorities[0];
        self.faces
            .iter()
            .position(|f| f.role == preferred_role)
            .or(Some(0))
            .map(FontId)
    }

    fn find_family_match(
        &self,
        families: &[String],
        base: char,
        ivs_selector: Option<char>,
        bold: bool,
        italic: bool,
    ) -> Option<FontId> {
        let covers = |idx: usize| -> bool {
            match ivs_selector {
                Some(vs) => self.face_covers_ivs(idx, base, vs),
                None => self.face_covers_char(idx, base),
            }
        };
        let target_weight: i32 = if bold { 700 } else { 400 };

        for fam in families {
            let is_generic = is_generic_family_keyword(fam);
            let matches_explicit = |f: &FontFaceEntry| -> bool {
                f.family.as_deref() == Some(fam.as_str()) || f.aliases.iter().any(|a| a == fam)
            };
            if is_generic && !self.faces.iter().any(matches_explicit) {
                continue;
            }
            let matches_any = |f: &FontFaceEntry| -> bool {
                matches_explicit(f)
                    || (!is_generic && f.open_type_families.iter().any(|n| n == fam))
            };

            // Pass A: exact style match across explicit names, aliases, and OpenType names
            // (including Variable Font `wght` axes covering the requested weight).
            if let Some((idx, _)) = self.faces.iter().enumerate().find(|(i, f)| {
                matches_any(f) && f.supports_bold_style(bold) && f.italic == italic && covers(*i)
            }) {
                return Some(FontId(idx));
            }

            // Pass B: style-relaxed match restricted to explicitly registered families/aliases
            // so role-only fonts do not hijack italic/bold fallbacks.
            let mut best: Option<(usize, bool, i32)> = None;
            for (i, f) in self.faces.iter().enumerate() {
                if !matches_explicit(f) || !covers(i) {
                    continue;
                }
                let italic_match = f.italic == italic;
                let weight_dist = if f.supports_bold_style(bold) {
                    0
                } else {
                    (i32::from(f.weight) - target_weight).abs()
                };
                let replace = match best {
                    None => true,
                    Some((_, bi, bd)) => {
                        (italic_match && !bi) || (italic_match == bi && weight_dist < bd)
                    }
                };
                if replace {
                    best = Some((i, italic_match, weight_dist));
                }
            }
            if let Some((idx, _, _)) = best {
                return Some(FontId(idx));
            }
        }
        None
    }

    /// Select the best bundled font face for an ASCII slice when a single face is guaranteed to
    /// win for every byte in `text` (matching per-character `select_font_for_char_styled`).
    pub(crate) fn select_font_for_ascii_slice(
        &self,
        text: &str,
        font_family: Option<&str>,
        bold: bool,
        italic: bool,
        mono: bool,
    ) -> Option<FontId> {
        if self.faces.is_empty() || font_family.is_some() || !text.is_ascii() || text.is_empty() {
            return None;
        }
        let mut mask = 0u128;
        for &b in text.as_bytes() {
            mask |= 1u128 << b;
        }
        let priorities = styled_role_priority(bold, italic, mono);
        for role in priorities {
            for (i, f) in self.faces.iter().enumerate() {
                if f.role == *role {
                    let cov = self.ascii_coverage.get(i).copied().unwrap_or(0);
                    if (cov & mask) == mask {
                        return Some(FontId(i));
                    }
                    if (cov & mask) != 0 {
                        return None;
                    }
                }
            }
        }
        for i in 0..self.faces.len() {
            let cov = self.ascii_coverage.get(i).copied().unwrap_or(0);
            if (cov & mask) == mask {
                return Some(FontId(i));
            }
            if (cov & mask) != 0 {
                return None;
            }
        }
        let preferred_role = priorities[0];
        self.faces
            .iter()
            .position(|f| f.role == preferred_role)
            .or(Some(0))
            .map(FontId)
    }

    /// Like [`Self::select_font_for_cluster_family`], taking an already-parsed family list so
    /// multi-character loops avoid re-parsing CSS `font-family` per cluster.
    pub(crate) fn select_font_for_cluster_parsed_families(
        &self,
        base: char,
        selector: Option<char>,
        families: &[String],
        bold: bool,
        italic: bool,
        mono: bool,
    ) -> Option<FontId> {
        if self.faces.is_empty() {
            return None;
        }
        if families.is_empty() {
            return self.select_font_for_cluster_styled(base, selector, bold, italic, mono);
        }
        let eff_mono = mono || families.iter().any(|f| f == "monospace");

        if let Some(vs) = selector {
            if let Some(id) = self.find_family_match(families, base, Some(vs), bold, italic) {
                return Some(id);
            }
            let role_order = styled_role_priority(bold, italic, eff_mono);
            for role in role_order {
                if let Some((idx, _)) = self
                    .faces
                    .iter()
                    .enumerate()
                    .find(|(i, f)| f.role == *role && self.face_covers_ivs(*i, base, vs))
                {
                    return Some(FontId(idx));
                }
            }
            if let Some((idx, _)) = self
                .faces
                .iter()
                .enumerate()
                .find(|(i, _)| self.face_covers_ivs(*i, base, vs))
            {
                return Some(FontId(idx));
            }
        }

        if let Some(id) = self.find_family_match(families, base, None, bold, italic) {
            return Some(id);
        }
        self.select_font_for_char_styled(base, bold, italic, eff_mono)
    }

    /// Select the best bundled font face for a `(base, optional variation_selector)` cluster,
    /// consulting a CSS `font-family` priority list before falling back to semantic roles.
    pub fn select_font_for_cluster_family(
        &self,
        base: char,
        selector: Option<char>,
        font_family: Option<&str>,
        bold: bool,
        italic: bool,
        mono: bool,
    ) -> Option<FontId> {
        if self.faces.is_empty() {
            return None;
        }
        let families = font_family.map(parse_font_family_list).unwrap_or_default();
        self.select_font_for_cluster_parsed_families(base, selector, &families, bold, italic, mono)
    }

    /// Select the best bundled font face for `ch`, consulting a CSS `font-family` priority list
    /// before falling back to semantic roles.
    pub fn select_font_for_char_family(
        &self,
        ch: char,
        font_family: Option<&str>,
        bold: bool,
        italic: bool,
        mono: bool,
    ) -> Option<FontId> {
        self.select_font_for_cluster_family(ch, None, font_family, bold, italic, mono)
    }

    /// Compute scaled vertical metrics for `id` at `font_size_pt`, honoring any `@font-face`
    /// `size-adjust`, `ascent-override`, `descent-override`, and `line-gap-override` descriptors.
    pub fn metrics(&self, id: FontId, font_size_pt: f32) -> FontMetrics {
        let ov = self.face_metrics_override(id);
        let eff_fs = font_size_pt * ov.size_adjust;
        let Some(entry) = self.faces.get(id.0) else {
            let ascent_pt = ov.ascent_override_em.unwrap_or(0.8) * eff_fs;
            let descent_pt = ov.descent_override_em.unwrap_or(0.2) * eff_fs;
            let line_gap_pt = ov.line_gap_override_em.map(|g| g * eff_fs);
            let line_height_pt = match line_gap_pt {
                Some(gap) => (ascent_pt + descent_pt + gap).max(0.1),
                None => (ascent_pt + descent_pt).max(font_size_pt * 1.25),
            };
            return FontMetrics {
                ascent_pt,
                descent_pt,
                line_height_pt,
            };
        };
        let ascent_pt = ov.ascent_override_em.unwrap_or(entry.ascent_em) * eff_fs;
        let descent_pt = ov.descent_override_em.unwrap_or(entry.descent_em) * eff_fs;
        let line_height_pt = match ov.line_gap_override_em {
            Some(gap_em) => (ascent_pt + descent_pt + gap_em * eff_fs).max(0.1),
            None => (ascent_pt + descent_pt).max(font_size_pt * 1.25),
        };
        FontMetrics {
            ascent_pt,
            descent_pt,
            line_height_pt,
        }
    }

    /// Return the `@font-face` composite-font metrics override for `id`.
    pub fn face_metrics_override(&self, id: FontId) -> FontFaceMetricsOverride {
        self.face_overrides.get(id.0).copied().unwrap_or_default()
    }

    /// Set `@font-face` composite-font metric overrides for `id`.
    pub fn set_face_metrics_override(&mut self, id: FontId, ov: FontFaceMetricsOverride) {
        if let Some(slot) = self.face_overrides.get_mut(id.0) {
            *slot = ov;
        }
    }

    /// Return the `@font-face` `size-adjust` multiplier for `id` (defaults to `1.0`).
    pub fn face_size_adjust(&self, id: FontId) -> f32 {
        self.face_overrides
            .get(id.0)
            .map(|ov| ov.size_adjust)
            .unwrap_or(1.0)
    }

    /// Compute the effective scaled font size in points for `id` (`requested_pt * size_adjust`).
    pub fn effective_font_size(&self, id: FontId, requested_pt: f32) -> f32 {
        (requested_pt * self.face_size_adjust(id)).max(0.1)
    }

    /// Return the `@font-face` `-sorane-baseline-shift` offset in nominal `em` units (`0.0` default).
    pub fn face_baseline_shift_em(&self, id: FontId) -> f32 {
        self.face_overrides
            .get(id.0)
            .map(|ov| ov.baseline_shift_em)
            .unwrap_or(0.0)
    }

    /// Return the central-baseline offset in `em` units above the alphabetic baseline for `id`,
    /// derived from OpenType `BASE` (`icft`/`icfb`/`ideo`) or `OS/2` (`sTypoAscender`/`sTypoDescender`/
    /// `sCapHeight`) per JLREQ §3.2.1 and CSS Writing Modes §4.2.
    pub fn face_central_baseline_offset_em(&self, id: FontId) -> f32 {
        self.central_baseline_offsets_em
            .get(id.0)
            .copied()
            .unwrap_or(0.30)
    }

    fn scale_cached_run(
        id: FontId,
        entry: &FontFaceEntry,
        raw: &[CachedRawGlyph],
        font_size_pt: f32,
        vertical: bool,
    ) -> ShapedGlyphRun {
        let scale = font_size_pt / entry.units_per_em;
        let mut advance_pt = 0.0_f32;
        let mut glyphs = Vec::with_capacity(raw.len());
        if vertical {
            for g in raw {
                let (x_adv, y_adv, x_off, y_off) = if g.y_advance == 0 {
                    (
                        0.0,
                        -font_size_pt,
                        -font_size_pt * 0.5,
                        -entry.ascent_em * font_size_pt,
                    )
                } else {
                    (
                        g.x_advance as f32 * scale,
                        g.y_advance as f32 * scale,
                        g.x_offset as f32 * scale,
                        g.y_offset as f32 * scale,
                    )
                };
                advance_pt += (-y_adv).max(0.0);
                glyphs.push(ShapedGlyph {
                    glyph_id: g.glyph_id,
                    cluster: g.cluster,
                    x_advance_pt: x_adv,
                    y_advance_pt: y_adv,
                    x_offset_pt: x_off,
                    y_offset_pt: y_off,
                });
            }
        } else {
            for g in raw {
                let x_adv = g.x_advance as f32 * scale;
                let y_adv = g.y_advance as f32 * scale;
                let x_off = g.x_offset as f32 * scale;
                let y_off = g.y_offset as f32 * scale;
                advance_pt += x_adv;
                glyphs.push(ShapedGlyph {
                    glyph_id: g.glyph_id,
                    cluster: g.cluster,
                    x_advance_pt: x_adv,
                    y_advance_pt: y_adv,
                    x_offset_pt: x_off,
                    y_offset_pt: y_off,
                });
            }
        }
        ShapedGlyphRun {
            font_id: id,
            glyphs,
            advance_pt,
        }
    }

    fn shape_raw_with_shaper(
        shaper: &harfrust::ShaperFont<'_, '_>,
        text: &str,
        vertical: bool,
        rtl: bool,
        lang: Option<&str>,
        canonical_features: &[OpenTypeFeature],
    ) -> Arc<[CachedRawGlyph]> {
        let mut buffer = harfrust::Buffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        if let Some(tag) = lang.map(str::trim).filter(|s| !s.is_empty())
            && let Ok(hr_lang) = harfrust::Language::from_str(tag)
        {
            buffer.set_language(Some(hr_lang));
        }
        if vertical {
            buffer.set_direction(harfrust::Direction::TopToBottom);
        } else if rtl {
            buffer.set_direction(harfrust::Direction::RightToLeft);
        }
        let mut hr_features: Vec<harfrust::Feature> =
            Vec::with_capacity(canonical_features.len() + usize::from(vertical));
        let has_vert = canonical_features.iter().any(|f| &f.tag == b"vert");
        if vertical && !has_vert {
            hr_features.push(harfrust::Feature::new(harfrust::Tag::new(b"vert"), 1, ..));
        }
        for f in canonical_features {
            hr_features.push(harfrust::Feature::new(
                harfrust::Tag::new(&f.tag),
                f.value,
                ..,
            ));
        }
        let _ = harfrust::shape(
            shaper,
            &mut buffer,
            harfrust::ShapeOptions::new().features(&hr_features),
        );
        let raw: Vec<CachedRawGlyph> = buffer
            .glyph_infos()
            .iter()
            .zip(buffer.glyph_positions().iter())
            .map(|(info, pos)| CachedRawGlyph {
                glyph_id: info.glyph_id,
                cluster: info.cluster,
                x_advance: pos.x_advance,
                y_advance: pos.y_advance,
                x_offset: pos.x_offset,
                y_offset: pos.y_offset,
            })
            .collect();
        Arc::from(raw)
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_raw_cached(
        &self,
        id: FontId,
        text: &str,
        vertical: bool,
        rtl: bool,
        lang: Option<&str>,
        features: &[OpenTypeFeature],
        variations: &[FontVariation],
        preparsed_shaper: Option<&harfrust::ShaperFont<'_, '_>>,
    ) -> Option<Arc<[CachedRawGlyph]>> {
        let hr_font = self.hr_fonts.get(id.0)?;
        if text.is_empty() {
            return None;
        }
        let is_simple = features.is_empty() && variations.is_empty();
        let can_cache_text = text.len() <= MAX_CACHED_SHAPE_TEXT_BYTES;
        if is_simple {
            let flags = u8::from(vertical) | (u8::from(rtl) << 1);
            let lang_key = lang
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase());
            if can_cache_text
                && let Ok(mut cache) = self.cache.lock()
                && let Some(raw) = cache
                    .simple_shapes
                    .get(&(id, flags))
                    .and_then(|buckets| buckets.get(&lang_key))
                    .and_then(|m| m.get(text))
                    .cloned()
            {
                cache.shape_hits += 1;
                return Some(raw);
            }
            let raw = match preparsed_shaper {
                Some(s) => {
                    Self::shape_raw_with_shaper(s, text, vertical, rtl, lang_key.as_deref(), &[])
                }
                None => {
                    let owned_shaper = harfrust::ShaperFont::new(hr_font);
                    Self::shape_raw_with_shaper(
                        &owned_shaper,
                        text,
                        vertical,
                        rtl,
                        lang_key.as_deref(),
                        &[],
                    )
                }
            };
            if let Ok(mut cache) = self.cache.lock() {
                cache.shape_misses += 1;
                if can_cache_text {
                    if cache.simple_shape_count >= MAX_SHAPE_CACHE_ENTRIES {
                        cache.simple_shapes.clear();
                        cache.simple_shape_count = 0;
                    }
                    let buckets = cache.simple_shapes.entry((id, flags)).or_default();
                    let map = buckets.entry(lang_key).or_default();
                    if map.insert(text.to_owned(), Arc::clone(&raw)).is_none() {
                        cache.simple_shape_count += 1;
                    }
                }
            }
            return Some(raw);
        }

        let canonical = canonicalize_features(features);
        let canonical_vars = canonicalize_variations(variations);
        let var_keys: Vec<([u8; 4], i32)> = canonical_vars
            .iter()
            .map(FontVariation::quantized_key)
            .collect();
        let norm_lang = lang
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let key = ShapeCacheKey {
            font_id: id,
            vertical,
            rtl,
            lang: norm_lang,
            features: canonical,
            variations: var_keys,
            text: if can_cache_text {
                text.to_owned()
            } else {
                String::new()
            },
        };
        if can_cache_text
            && let Ok(mut cache) = self.cache.lock()
            && let Some(raw) = cache.shapes.get(&key).cloned()
        {
            cache.shape_hits += 1;
            return Some(raw);
        }
        let raw = if !canonical_vars.is_empty() {
            let hr_vars = canonical_vars
                .iter()
                .map(|v| harfrust::font::Variation::new(harfrust::Tag::new(&v.tag), v.value));
            let varied_font = hr_font.instance_builder().variations(hr_vars).build();
            let varied_shaper = harfrust::ShaperFont::new(&varied_font);
            Self::shape_raw_with_shaper(
                &varied_shaper,
                text,
                vertical,
                rtl,
                key.lang.as_deref(),
                &key.features,
            )
        } else {
            match preparsed_shaper {
                Some(s) => Self::shape_raw_with_shaper(
                    s,
                    text,
                    vertical,
                    rtl,
                    key.lang.as_deref(),
                    &key.features,
                ),
                None => {
                    let owned_shaper = harfrust::ShaperFont::new(hr_font);
                    Self::shape_raw_with_shaper(
                        &owned_shaper,
                        text,
                        vertical,
                        rtl,
                        key.lang.as_deref(),
                        &key.features,
                    )
                }
            }
        };
        if let Ok(mut cache) = self.cache.lock() {
            cache.shape_misses += 1;
            if can_cache_text {
                if cache.shapes.len() >= MAX_SHAPE_CACHE_ENTRIES {
                    cache.shapes.clear();
                }
                cache.shapes.insert(key, Arc::clone(&raw));
            }
        }
        Some(raw)
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_cached_inner(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        vertical: bool,
        rtl: bool,
        lang: Option<&str>,
        features: &[OpenTypeFeature],
        variations: &[FontVariation],
        preparsed_shaper: Option<&harfrust::ShaperFont<'_, '_>>,
    ) -> ShapedGlyphRun {
        let Some(entry) = self.faces.get(id.0) else {
            return ShapedGlyphRun {
                font_id: id,
                glyphs: Vec::new(),
                advance_pt: 0.0,
            };
        };
        let Some(raw) = self.shape_raw_cached(
            id,
            text,
            vertical,
            rtl,
            lang,
            features,
            variations,
            preparsed_shaper,
        ) else {
            return ShapedGlyphRun {
                font_id: id,
                glyphs: Vec::new(),
                advance_pt: 0.0,
            };
        };
        Self::scale_cached_run(id, entry, &raw, font_size_pt, vertical)
    }

    #[allow(clippy::too_many_arguments)]
    fn measure_advance_inner(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        rtl: bool,
        lang: Option<&str>,
        features: &[OpenTypeFeature],
        variations: &[FontVariation],
        letter_spacing_pt: f32,
        preparsed_shaper: Option<&harfrust::ShaperFont<'_, '_>>,
    ) -> f32 {
        let Some(entry) = self.faces.get(id.0) else {
            return 0.0;
        };
        let Some(raw) = self.shape_raw_cached(
            id,
            text,
            false,
            rtl,
            lang,
            features,
            variations,
            preparsed_shaper,
        ) else {
            return 0.0;
        };
        let scale = font_size_pt / entry.units_per_em;
        if letter_spacing_pt.abs() <= 0.001 {
            let mut advance_pt = 0.0_f32;
            for g in raw.iter() {
                advance_pt += g.x_advance as f32 * scale;
            }
            advance_pt
        } else {
            raw.iter()
                .map(|g| (g.x_advance as f32 * scale + letter_spacing_pt).max(0.0))
                .sum()
        }
    }

    /// Shape a font-homogeneous UTF-8 string using `harfrust` (with deterministic memoization).
    pub fn shape_run(&self, id: FontId, text: &str, font_size_pt: f32) -> ShapedGlyphRun {
        self.shape_cached_inner(id, text, font_size_pt, false, false, None, &[], &[], None)
    }

    /// Shape a font-homogeneous UTF-8 string horizontally with explicit OpenType features.
    pub fn shape_run_with_features(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        features: &[OpenTypeFeature],
    ) -> ShapedGlyphRun {
        self.shape_cached_inner(
            id,
            text,
            font_size_pt,
            false,
            false,
            None,
            features,
            &[],
            None,
        )
    }

    /// Shape a font-homogeneous UTF-8 string horizontally with explicit RTL direction, OpenType
    /// features, and Variable Font axis coordinates.
    pub fn shape_run_full(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        rtl: bool,
        features: &[OpenTypeFeature],
        variations: &[FontVariation],
    ) -> ShapedGlyphRun {
        self.shape_cached_inner(
            id,
            text,
            font_size_pt,
            false,
            rtl,
            None,
            features,
            variations,
            None,
        )
    }

    /// Shape a font-homogeneous UTF-8 string horizontally with explicit RTL direction, OpenType
    /// features, Variable Font axis coordinates, and optional BCP 47 language tag (enabling
    /// OpenType `locl` regional glyph forms).
    #[allow(clippy::too_many_arguments)]
    pub fn shape_run_full_lang(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        rtl: bool,
        features: &[OpenTypeFeature],
        variations: &[FontVariation],
        lang: Option<&str>,
    ) -> ShapedGlyphRun {
        self.shape_cached_inner(
            id,
            text,
            font_size_pt,
            false,
            rtl,
            lang,
            features,
            variations,
            None,
        )
    }

    /// Shape a font-homogeneous UTF-8 string vertically (`Direction::TopToBottom` + OpenType `vert` GSUB).
    ///
    /// Returned glyph offsets/advances follow `harfrust` / `krilla` convention (negative `y_advance_pt`
    /// moves downward along the column), while [`ShapedGlyphRun::advance_pt`] reports the positive
    /// downward vertical span in points (`pt`).
    pub fn shape_run_vertical(&self, id: FontId, text: &str, font_size_pt: f32) -> ShapedGlyphRun {
        self.shape_cached_inner(id, text, font_size_pt, true, false, None, &[], &[], None)
    }

    /// Shape a font-homogeneous UTF-8 string vertically with explicit OpenType features
    /// (`vert` is automatically enabled unless explicitly overridden in `features`).
    pub fn shape_run_vertical_with_features(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        features: &[OpenTypeFeature],
    ) -> ShapedGlyphRun {
        self.shape_cached_inner(
            id,
            text,
            font_size_pt,
            true,
            false,
            None,
            features,
            &[],
            None,
        )
    }

    /// Shape a font-homogeneous UTF-8 string vertically with explicit OpenType features and
    /// Variable Font axis coordinates.
    pub fn shape_run_vertical_full(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        features: &[OpenTypeFeature],
        variations: &[FontVariation],
    ) -> ShapedGlyphRun {
        self.shape_cached_inner(
            id,
            text,
            font_size_pt,
            true,
            false,
            None,
            features,
            variations,
            None,
        )
    }

    /// Shape a font-homogeneous UTF-8 string vertically with explicit OpenType features, Variable
    /// Font axis coordinates, and optional BCP 47 language tag (`locl`).
    pub fn shape_run_vertical_full_lang(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        features: &[OpenTypeFeature],
        variations: &[FontVariation],
        lang: Option<&str>,
    ) -> ShapedGlyphRun {
        self.shape_cached_inner(
            id,
            text,
            font_size_pt,
            true,
            false,
            lang,
            features,
            variations,
            None,
        )
    }

    /// Return whether a registered font face contains the specified OpenType table (zero-copy).
    pub(crate) fn has_table(&self, id: FontId, tag: [u8; 4]) -> bool {
        let Some(entry) = self.faces.get(id.0) else {
            return false;
        };
        FontRef::from_index(&entry.data, entry.face_index)
            .ok()
            .is_some_and(|fr| fr.data_for_tag(skrifa::Tag::new(&tag)).is_some())
    }

    /// Lazily cache a parsed per-face OpenType table (e.g. `MATH`) without coupling `font`
    /// to higher-level layout modules.
    pub(crate) fn get_or_init_table_cache<T: Send + Sync + 'static>(
        &self,
        id: FontId,
        init: impl FnOnce() -> Option<T>,
    ) -> Option<Arc<T>> {
        let key = (id.0, std::any::TypeId::of::<T>());
        if let Ok(cache) = self.cache.lock()
            && let Some(entry) = cache.table_cache.get(&key)
        {
            return entry
                .as_ref()
                .and_then(|any| Arc::clone(any).downcast::<T>().ok());
        }
        let parsed = init().map(Arc::new);
        let erased: CachedFontTable = parsed
            .as_ref()
            .map(|arc| Arc::clone(arc) as Arc<dyn std::any::Any + Send + Sync>);
        if let Ok(mut cache) = self.cache.lock() {
            cache.table_cache.insert(key, erased);
        }
        parsed
    }

    /// Read raw bytes of an OpenType table (e.g. `*b"MATH"`) together with the face's `units_per_em`.
    pub fn raw_table_data(&self, id: FontId, tag: [u8; 4]) -> Option<(Vec<u8>, f32)> {
        use skrifa::raw::TableProvider as _;
        let entry = self.faces.get(id.0)?;
        let font_ref = FontRef::from_index(&entry.data, entry.face_index).ok()?;
        let data = font_ref.data_for_tag(skrifa::Tag::new(&tag))?;
        Some((data.as_bytes().to_vec(), entry.units_per_em))
    }

    /// Inspect OpenType format capabilities for a registered font face, including modern tables
    /// (`CFF2`, `COLR` v0/v1, `SVG`, `sbix`, `CBDT`, `fvar`, `avar` v2, `VVAR`, `VORG`),
    /// CJK vertical/punctuation layout features (`vert`/`vrt2`/`vhal`/`vpal`/`vkrn`/`vchw`/`vkna`/`halt`/`palt`/`chws`/`ruby`),
    /// and Beyond 64K glyph count detection (`num_glyphs > 65_535`).
    pub fn font_capabilities(&self, id: FontId) -> Option<FontFormatCapabilities> {
        let entry = self.faces.get(id.0)?;
        inspect_font_capabilities(&entry.data, entry.face_index)
    }

    /// Return `true` if shaping `ch` vertically with OpenType `vert` GSUB produces a distinct
    /// non-`.notdef` glyph compared to horizontal shaping (used for UAX #50 `Tr` fallback rotation).
    pub fn has_vert_substitution(&self, id: FontId, ch: char) -> bool {
        if let Ok(cache) = self.cache.lock()
            && let Some(&cached) = cache.vert_sub.get(&(id.0, ch))
        {
            return cached;
        }
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let h_gid = self
            .shape_raw_cached(id, s, false, false, None, &[], &[], None)
            .and_then(|g| g.first().map(|x| x.glyph_id))
            .unwrap_or(0);
        let v_gid = self
            .shape_raw_cached(id, s, true, false, None, &[], &[], None)
            .and_then(|g| g.first().map(|x| x.glyph_id))
            .unwrap_or(0);
        let result = v_gid != 0 && v_gid != h_gid;
        if let Ok(mut cache) = self.cache.lock() {
            if cache.vert_sub.len() >= MAX_CHARMAP_CACHE_ENTRIES {
                cache.vert_sub.clear();
            }
            cache.vert_sub.insert((id.0, ch), result);
        }
        result
    }

    /// Extract vector outline path commands for a 32-bit OpenType `glyph_id` (including Beyond 64K
    /// `glyph_id > 65_535` in `CFF2` / extended `glyf` fonts) at `font_size_pt` and optional
    /// Variable Font coordinates.
    pub fn glyph_outline_commands(
        &self,
        id: FontId,
        glyph_id: u32,
        font_size_pt: f32,
        variations: &[FontVariation],
    ) -> Option<Vec<GlyphOutlineCommand>> {
        use skrifa::outline::{DrawSettings, OutlinePen};

        struct Collector(Vec<GlyphOutlineCommand>);
        impl OutlinePen for Collector {
            fn move_to(&mut self, x: f32, y: f32) {
                self.0.push(GlyphOutlineCommand::MoveTo(x, y));
            }
            fn line_to(&mut self, x: f32, y: f32) {
                self.0.push(GlyphOutlineCommand::LineTo(x, y));
            }
            fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
                self.0.push(GlyphOutlineCommand::QuadTo(cx0, cy0, x, y));
            }
            fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
                self.0
                    .push(GlyphOutlineCommand::CurveTo(cx0, cy0, cx1, cy1, x, y));
            }
            fn close(&mut self) {
                self.0.push(GlyphOutlineCommand::Close);
            }
        }

        let entry = self.faces.get(id.0)?;
        let font_ref = FontRef::from_index(&entry.data, entry.face_index).ok()?;
        let outlines = font_ref.outline_glyphs();
        let glyph = outlines.get(skrifa::GlyphId::new(glyph_id))?;
        let location = if variations.is_empty() {
            skrifa::instance::Location::default()
        } else {
            let settings: Vec<(skrifa::Tag, f32)> = variations
                .iter()
                .map(|v| (skrifa::Tag::new(&v.tag), v.value))
                .collect();
            font_ref.axes().location(settings)
        };
        let mut pen = Collector(Vec::new());
        glyph
            .draw(
                DrawSettings::unhinted(Size::new(font_size_pt), &location),
                &mut pen,
            )
            .ok()?;
        Some(pen.0)
    }

    /// Return `true` when font face `id` contains OpenType `COLR` and `CPAL` color font tables.
    pub fn has_colr_table(&self, id: FontId) -> bool {
        self.has_colr.get(id.0).copied().unwrap_or(false)
    }

    /// Extract vector paint commands for an OpenType `COLR` v0 or v1 color glyph at `font_size_pt`
    /// in Y-up point coordinates relative to the glyph origin.
    ///
    /// Returns `None` when `id` has no `COLR`/`CPAL` tables or `glyph_id` has no color glyph
    /// definition (callers then fall back to normal monochrome outline/font rendering).
    pub fn extract_colr_glyph_commands(
        &self,
        id: FontId,
        glyph_id: u32,
        font_size_pt: f32,
        foreground: [u8; 4],
        variations: &[FontVariation],
    ) -> Option<Vec<ColrGlyphCmd>> {
        if !self.has_colr_table(id) || !font_size_pt.is_finite() || font_size_pt <= 0.0 {
            return None;
        }
        use skrifa::color::{
            Brush, ColorGlyphCollection, ColorPainter, ColorStop, CompositeMode, Extend,
            Transform as ColrTransform,
        };
        use skrifa::outline::{DrawSettings, OutlinePen};

        let entry = self.faces.get(id.0)?;
        let font_ref = FontRef::from_index(&entry.data, entry.face_index).ok()?;
        let colr_coll = ColorGlyphCollection::new(&font_ref);
        let color_glyph = colr_coll.get(skrifa::GlyphId::new(glyph_id))?;

        let cpal = font_ref.cpal().ok()?;
        let palette: Vec<[u8; 4]> = cpal
            .color_records_array()
            .and_then(|res| res.ok())
            .map(|recs| {
                recs.iter()
                    .map(|r| [r.red, r.green, r.blue, r.alpha])
                    .collect()
            })
            .unwrap_or_default();

        let location = if variations.is_empty() {
            skrifa::instance::Location::default()
        } else {
            let settings: Vec<(skrifa::Tag, f32)> = variations
                .iter()
                .map(|v| (skrifa::Tag::new(&v.tag), v.value))
                .collect();
            font_ref.axes().location(settings)
        };
        let scale = font_size_pt / entry.units_per_em.max(1.0);
        let outlines = font_ref.outline_glyphs();

        struct OutlineCollector(Vec<GlyphOutlineCommand>);
        impl OutlinePen for OutlineCollector {
            fn move_to(&mut self, x: f32, y: f32) {
                self.0.push(GlyphOutlineCommand::MoveTo(x, y));
            }
            fn line_to(&mut self, x: f32, y: f32) {
                self.0.push(GlyphOutlineCommand::LineTo(x, y));
            }
            fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
                self.0.push(GlyphOutlineCommand::QuadTo(cx0, cy0, x, y));
            }
            fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
                self.0
                    .push(GlyphOutlineCommand::CurveTo(cx0, cy0, cx1, cy1, x, y));
            }
            fn close(&mut self) {
                self.0.push(GlyphOutlineCommand::Close);
            }
        }

        struct Recorder<'a> {
            outlines: skrifa::outline::OutlineGlyphCollection<'a>,
            location: &'a skrifa::instance::Location,
            font_size_pt: f32,
            scale: f32,
            palette: &'a [[u8; 4]],
            foreground: [u8; 4],
            cmds: Vec<ColrGlyphCmd>,
        }

        impl Recorder<'_> {
            fn resolve_color(&self, palette_index: u16, alpha: f32) -> [u8; 4] {
                let base = if palette_index == 0xFFFF {
                    self.foreground
                } else {
                    self.palette
                        .get(usize::from(palette_index))
                        .copied()
                        .unwrap_or(self.foreground)
                };
                let eff_a = (f32::from(base[3]) * alpha.clamp(0.0, 1.0))
                    .round()
                    .clamp(0.0, 255.0) as u8;
                [base[0], base[1], base[2], eff_a]
            }

            fn convert_extend(extend: Extend) -> ColrExtend {
                match extend {
                    Extend::Pad => ColrExtend::Pad,
                    Extend::Repeat => ColrExtend::Repeat,
                    Extend::Reflect => ColrExtend::Reflect,
                    _ => ColrExtend::Pad,
                }
            }

            fn convert_stops(&self, stops: &[ColorStop]) -> Vec<ColrStop> {
                stops
                    .iter()
                    .map(|s| ColrStop {
                        offset: s.offset.clamp(0.0, 1.0),
                        rgba: self.resolve_color(s.palette_index, s.alpha),
                    })
                    .collect()
            }

            fn convert_brush(&self, brush: Brush<'_>) -> ColrBrush {
                match brush {
                    Brush::Solid {
                        palette_index,
                        alpha,
                    } => ColrBrush::Solid(self.resolve_color(palette_index, alpha)),
                    Brush::LinearGradient {
                        p0,
                        p1,
                        color_stops,
                        extend,
                    } => {
                        let stops = self.convert_stops(color_stops);
                        if stops.len() == 1 {
                            ColrBrush::Solid(stops[0].rgba)
                        } else {
                            ColrBrush::LinearGradient {
                                p0: [p0.x * self.scale, p0.y * self.scale],
                                p1: [p1.x * self.scale, p1.y * self.scale],
                                stops,
                                extend: Self::convert_extend(extend),
                            }
                        }
                    }
                    Brush::RadialGradient {
                        c0,
                        r0,
                        c1,
                        r1,
                        color_stops,
                        extend,
                    } => {
                        let stops = self.convert_stops(color_stops);
                        if stops.len() == 1 {
                            ColrBrush::Solid(stops[0].rgba)
                        } else {
                            ColrBrush::RadialGradient {
                                c0: [c0.x * self.scale, c0.y * self.scale],
                                r0: (r0 * self.scale).max(0.0),
                                c1: [c1.x * self.scale, c1.y * self.scale],
                                r1: (r1 * self.scale).max(0.0),
                                stops,
                                extend: Self::convert_extend(extend),
                            }
                        }
                    }
                    Brush::SweepGradient { color_stops, .. } => {
                        // Fallback for sweep gradients: solid average/first stop color.
                        let rgba = color_stops
                            .first()
                            .map(|s| self.resolve_color(s.palette_index, s.alpha))
                            .unwrap_or(self.foreground);
                        ColrBrush::Solid(rgba)
                    }
                }
            }

            fn extract_outline(&self, gid: skrifa::GlyphId) -> Vec<GlyphOutlineCommand> {
                let Some(glyph) = self.outlines.get(gid) else {
                    return Vec::new();
                };
                let mut pen = OutlineCollector(Vec::new());
                let _ = glyph.draw(
                    DrawSettings::unhinted(Size::new(self.font_size_pt), self.location),
                    &mut pen,
                );
                pen.0
            }
        }

        impl ColorPainter for Recorder<'_> {
            fn push_transform(&mut self, t: ColrTransform) {
                self.cmds.push(ColrGlyphCmd::PushTransform([
                    t.xx,
                    t.yx,
                    t.xy,
                    t.yy,
                    t.dx * self.scale,
                    t.dy * self.scale,
                ]));
            }
            fn pop_transform(&mut self) {
                self.cmds.push(ColrGlyphCmd::PopTransform);
            }
            fn push_clip_glyph(&mut self, glyph_id: skrifa::GlyphId) {
                let outline = self.extract_outline(glyph_id);
                self.cmds.push(ColrGlyphCmd::PushClipOutline(outline));
            }
            fn push_clip_box(&mut self, clip_box: skrifa::metrics::BoundingBox) {
                self.cmds.push(ColrGlyphCmd::PushClipBox(
                    clip_box.x_min * self.scale,
                    clip_box.y_min * self.scale,
                    clip_box.x_max * self.scale,
                    clip_box.y_max * self.scale,
                ));
            }
            fn pop_clip(&mut self) {
                self.cmds.push(ColrGlyphCmd::PopClip);
            }
            fn fill(&mut self, brush: Brush<'_>) {
                let b = self.convert_brush(brush);
                self.cmds.push(ColrGlyphCmd::Fill(b));
            }
            fn fill_glyph(
                &mut self,
                glyph_id: skrifa::GlyphId,
                brush_transform: Option<ColrTransform>,
                brush: Brush<'_>,
            ) {
                if let Some(t) = brush_transform {
                    self.push_clip_glyph(glyph_id);
                    self.push_transform(t);
                    self.fill(brush);
                    self.pop_transform();
                    self.pop_clip();
                } else {
                    let outline = self.extract_outline(glyph_id);
                    let b = self.convert_brush(brush);
                    self.cmds.push(ColrGlyphCmd::FillOutline(outline, b));
                }
            }
            fn push_layer(&mut self, _composite_mode: CompositeMode) {}
            fn pop_layer(&mut self) {}
        }

        let mut rec = Recorder {
            outlines,
            location: &location,
            font_size_pt,
            scale,
            palette: &palette,
            foreground,
            cmds: Vec::new(),
        };
        color_glyph.paint(&location, &mut rec).ok()?;
        (!rec.cmds.is_empty()).then_some(rec.cmds)
    }

    /// Look up the nominal OpenType glyph ID mapped from `ch` in the given font face.
    pub fn glyph_id_for_char(&self, id: FontId, ch: char) -> Option<u16> {
        let gid = self.cached_charmap_lookup(id.0, ch)?;
        u16::try_from(gid).ok().filter(|&g| g != 0)
    }

    /// Return `(x_advance_pt, ascent_pt, descent_pt)` for a raw glyph ID at `font_size_pt`.
    pub fn glyph_advance_and_bounds_pt(
        &self,
        id: FontId,
        glyph_id: u16,
        font_size_pt: f32,
    ) -> Option<(f32, f32, f32)> {
        if !font_size_pt.is_finite() || font_size_pt <= 0.0 {
            return None;
        }
        let entry = self.faces.get(id.0)?;
        let font_ref = FontRef::from_index(&entry.data, entry.face_index).ok()?;
        let gm = font_ref.glyph_metrics(Size::new(font_size_pt), LocationRef::default());
        let gid = skrifa::GlyphId::new(u32::from(glyph_id));
        let adv = gm.advance_width(gid).unwrap_or(font_size_pt * 0.5);
        let (asc, desc) = if let Some(bbox) = gm.bounds(gid) {
            (bbox.y_max.max(0.0), (-bbox.y_min).max(0.0))
        } else {
            (
                entry.ascent_em * font_size_pt,
                entry.descent_em * font_size_pt,
            )
        };
        Some((adv, asc, desc))
    }

    /// Select the preferred font face for OpenType `MATH` table metrics.
    ///
    /// Prefers the first matching `font_family` face with a `MATH` table, then `FontRole::Regular`
    /// if it carries a `MATH` table, then any registered face with a `MATH` table, and finally
    /// `FontRole::Regular` (or `FontId(0)`).
    pub fn preferred_math_font_id(&self, font_family: Option<&str>) -> Option<FontId> {
        if self.faces.is_empty() {
            return None;
        }
        let families = font_family.map(parse_font_family_list).unwrap_or_default();
        for fam in &families {
            for (idx, f) in self.faces.iter().enumerate() {
                let matches = f.family.as_deref() == Some(fam.as_str())
                    || f.aliases.iter().any(|a| a == fam)
                    || f.open_type_families.iter().any(|a| a == fam);
                if matches && self.has_table(FontId(idx), *b"MATH") {
                    return Some(FontId(idx));
                }
            }
        }
        if let Some((idx, _)) = self
            .faces
            .iter()
            .enumerate()
            .find(|(i, f)| f.role == FontRole::Regular && self.has_table(FontId(*i), *b"MATH"))
        {
            return Some(FontId(idx));
        }
        if let Some((idx, _)) = self
            .faces
            .iter()
            .enumerate()
            .find(|(i, _)| self.has_table(FontId(*i), *b"MATH"))
        {
            return Some(FontId(idx));
        }
        self.faces
            .iter()
            .position(|f| f.role == FontRole::Regular)
            .map(FontId)
            .or(Some(FontId(0)))
    }

    /// Build a deterministic `usvg::fontdb::Database` containing ONLY fonts from this bundle.
    ///
    /// Never calls `load_system_fonts()`, guaranteeing cross-machine SVG/PDF determinism.
    /// Skips any font container carrying an OpenType `SVG ` table so `usvg` cannot fall back
    /// to `Options::default()` and perform local filesystem reads while flattening SVG glyphs.
    #[cfg(feature = "svg")]
    pub fn build_usvg_fontdb(&self) -> Arc<usvg::fontdb::Database> {
        let mut db = usvg::fontdb::Database::new();
        let mut regular = None;
        let mut mono = None;
        let mut loaded_by_ptr: HashMap<usize, Vec<usvg::fontdb::ID>> = HashMap::new();
        for entry in &self.faces {
            if container_has_opentype_table(&entry.data, *b"SVG ")
                || validate_ttc_header_bounds(&entry.data).is_err()
            {
                continue;
            }
            let ptr = Arc::as_ptr(&entry.data) as usize;
            let loaded = loaded_by_ptr.entry(ptr).or_insert_with(|| {
                db.load_font_source(usvg::fontdb::Source::Binary(entry.data.clone()))
                    .into_iter()
                    .collect()
            });
            let family = loaded
                .iter()
                .filter_map(|&id| db.face(id))
                .find(|face| face.index == entry.face_index)
                .and_then(|face| face.families.first())
                .map(|(family, _)| family.clone());
            match entry.role {
                FontRole::Regular if regular.is_none() => regular = family,
                FontRole::Mono if mono.is_none() => mono = family,
                _ => {}
            }
        }
        // usvg falls back to the generic serif family when a named SVG font is absent.
        // Resolve generic families from the registered fonts, keeping fallback deterministic.
        if let Some(family) = regular.or_else(|| {
            db.faces()
                .find_map(|face| face.families.first().map(|(family, _)| family.clone()))
        }) {
            db.set_serif_family(family.clone());
            db.set_sans_serif_family(family.clone());
            db.set_monospace_family(mono.unwrap_or(family));
        }
        Arc::new(db)
    }
}

impl<'a> ShapingSession<'a> {
    /// Return the underlying [`FontBundle`].
    pub fn bundle(&self) -> &'a FontBundle {
        self.bundle
    }

    fn hr_shaper(&mut self, id: FontId) -> Option<&harfrust::ShaperFont<'a, 'a>> {
        let hr_font = self.bundle.hr_fonts.get(id.0)?;
        let slot = self.hr_shapers.get_mut(id.0)?;
        if slot.is_none() {
            *slot = Some(harfrust::ShaperFont::new(hr_font));
        }
        slot.as_ref()
    }

    /// Return a lazily cached `skrifa::FontRef` for `id`.
    pub fn font_ref(&mut self, id: FontId) -> Option<&FontRef<'a>> {
        let entry = self.bundle.faces.get(id.0)?;
        let slot = self.sk_refs.get_mut(id.0)?;
        if slot.is_none() {
            *slot = FontRef::from_index(&entry.data, entry.face_index).ok();
        }
        slot.as_ref()
    }

    /// Shape a font-homogeneous UTF-8 string horizontally, reusing pre-parsed
    /// `harfrust::ShaperFont` handles and the bundle's deterministic shaping cache.
    pub fn shape_run_with_features(
        &mut self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        features: &[OpenTypeFeature],
    ) -> ShapedGlyphRun {
        let bundle = self.bundle;
        let shaper = self.hr_shaper(id);
        bundle.shape_cached_inner(
            id,
            text,
            font_size_pt,
            false,
            false,
            None,
            features,
            &[],
            shaper,
        )
    }

    /// Shape a font-homogeneous UTF-8 string horizontally with default features.
    pub fn shape_run(&mut self, id: FontId, text: &str, font_size_pt: f32) -> ShapedGlyphRun {
        self.shape_run_with_features(id, text, font_size_pt, &[])
    }

    /// Shape a font-homogeneous UTF-8 string vertically with explicit OpenType features.
    pub fn shape_run_vertical_with_features(
        &mut self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        features: &[OpenTypeFeature],
    ) -> ShapedGlyphRun {
        let bundle = self.bundle;
        let shaper = self.hr_shaper(id);
        bundle.shape_cached_inner(
            id,
            text,
            font_size_pt,
            true,
            false,
            None,
            features,
            &[],
            shaper,
        )
    }

    /// Shape a font-homogeneous UTF-8 string vertically with default `vert` feature.
    pub fn shape_run_vertical(
        &mut self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
    ) -> ShapedGlyphRun {
        self.shape_run_vertical_with_features(id, text, font_size_pt, &[])
    }

    /// Shape a horizontal run with optional RTL direction, OpenType features, variable font
    /// axes, and BCP 47 language tag while reusing lazily pre-parsed `harfrust::ShaperFont` handles.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn shape_run_full(
        &mut self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        rtl: bool,
        features: &[OpenTypeFeature],
        variations: &[FontVariation],
        lang: Option<&str>,
    ) -> ShapedGlyphRun {
        let bundle = self.bundle;
        let shaper = self.hr_shaper(id);
        bundle.shape_cached_inner(
            id,
            text,
            font_size_pt,
            false,
            rtl,
            lang,
            features,
            variations,
            shaper,
        )
    }

    /// Measure a horizontal run's advance width without allocating a `Vec<ShapedGlyph>`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn measure_run_advance_full(
        &mut self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        rtl: bool,
        features: &[OpenTypeFeature],
        variations: &[FontVariation],
        lang: Option<&str>,
        letter_spacing_pt: f32,
    ) -> f32 {
        let bundle = self.bundle;
        let shaper = self.hr_shaper(id);
        bundle.measure_advance_inner(
            id,
            text,
            font_size_pt,
            rtl,
            lang,
            features,
            variations,
            letter_spacing_pt,
            shaper,
        )
    }
}

/// Gradient spread / extend mode for OpenType `COLR` v1 color glyphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColrExtend {
    /// Clamp to boundary stop colors (`EXTEND_PAD`).
    Pad,
    /// Repeat gradient cyclically (`EXTEND_REPEAT`).
    Repeat,
    /// Mirror gradient symmetrically (`EXTEND_REFLECT`).
    Reflect,
}

/// One color stop inside a `COLR` v1 gradient brush.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColrStop {
    /// Normalized stop offset (`0.0..=1.0`).
    pub offset: f32,
    /// Resolved sRGBA `[r, g, b, a]` color (with `CPAL` lookup and stop alpha applied).
    pub rgba: [u8; 4],
}

/// Fill paint for a `COLR` v0/v1 color glyph layer.
#[derive(Debug, Clone, PartialEq)]
pub enum ColrBrush {
    /// Solid sRGBA fill.
    Solid([u8; 4]),
    /// Linear gradient in glyph Y-up point coordinates.
    LinearGradient {
        /// Start point `[x, y]` in `pt`.
        p0: [f32; 2],
        /// End point `[x, y]` in `pt`.
        p1: [f32; 2],
        /// Ordered gradient stops.
        stops: Vec<ColrStop>,
        /// Spread mode.
        extend: ColrExtend,
    },
    /// Two-circle radial gradient in glyph Y-up point coordinates.
    RadialGradient {
        /// Start circle center `[x, y]` in `pt`.
        c0: [f32; 2],
        /// Start circle radius in `pt`.
        r0: f32,
        /// End circle center `[x, y]` in `pt`.
        c1: [f32; 2],
        /// End circle radius in `pt`.
        r1: f32,
        /// Ordered gradient stops.
        stops: Vec<ColrStop>,
        /// Spread mode.
        extend: ColrExtend,
    },
}

/// One vector paint operation extracted from an OpenType `COLR` v0/v1 glyph (Y-up `pt` coordinates).
#[derive(Debug, Clone, PartialEq)]
pub enum ColrGlyphCmd {
    /// Concatenate 2D affine matrix `[xx, yx, xy, yy, dx, dy]`.
    PushTransform([f32; 6]),
    /// Restore prior transform matrix.
    PopTransform,
    /// Intersect clip region with a glyph outline path.
    PushClipOutline(Vec<GlyphOutlineCommand>),
    /// Intersect clip region with a rectangle `(x_min, y_min, x_max, y_max)`.
    PushClipBox(f32, f32, f32, f32),
    /// Restore prior clip region.
    PopClip,
    /// Fill current clip region with `brush`.
    Fill(ColrBrush),
    /// Directly fill a glyph outline path with `brush` (fast path for COLR v0 & un-transformed layers).
    FillOutline(Vec<GlyphOutlineCommand>, ColrBrush),
}

/// Vector outline drawing command extracted from a 32-bit OpenType glyph ID (including Beyond 64K).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GlyphOutlineCommand {
    /// Move current point to `(x, y)` in font-scaled points (`y` upward).
    MoveTo(f32, f32),
    /// Straight line segment to `(x, y)`.
    LineTo(f32, f32),
    /// Quadratic Bézier curve with control `(cx0, cy0)` and end `(x, y)`.
    QuadTo(f32, f32, f32, f32),
    /// Cubic Bézier curve with controls `(cx0, cy0)`, `(cx1, cy1)` and end `(x, y)`.
    CurveTo(f32, f32, f32, f32, f32, f32),
    /// Close the current contour.
    Close,
}

/// Summary of OpenType tables, modern font formats, CJK vertical/punctuation layout features,
/// and Beyond 64K glyph-count support detected in a font face.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct FontFormatCapabilities {
    /// TrueType quadratic outlines (`glyf` + `loca`).
    pub has_glyf: bool,
    /// Compact Font Format v1 cubic outlines (`CFF `).
    pub has_cff: bool,
    /// Compact Font Format v2 variable/Beyond-64K cubic outlines (`CFF2`).
    pub has_cff2: bool,
    /// OpenType `COLR` v0 (or v1 superset) color glyphs.
    pub has_colr_v0: bool,
    /// OpenType `COLR` v1 vector gradients/compositing color glyphs.
    pub has_colr_v1: bool,
    /// OpenType `SVG ` color glyphs.
    pub has_svg: bool,
    /// Apple `sbix` bitmap color glyphs.
    pub has_sbix: bool,
    /// Google `CBDT`/`CBLC` bitmap color glyphs.
    pub has_cbdt: bool,
    /// OpenType Variable Font (`fvar`).
    pub is_variable: bool,
    /// OpenType `avar` version 2.0 multi-axis mapping table.
    pub has_avar2: bool,
    /// Vertical metrics variations (`VVAR`).
    pub has_vvar: bool,
    /// Vertical header (`vhea`), vertical metrics (`vmtx`), and CFF vertical origins (`VORG`).
    pub has_vhea: bool,
    /// Vertical metrics table (`vmtx`).
    pub has_vmtx: bool,
    /// Vertical origin table (`VORG`).
    pub has_vorg: bool,
    /// OpenType `vert` vertical alternate substitution.
    pub has_vert: bool,
    /// OpenType `vrt2` vertical alternate & rotation substitution.
    pub has_vrt2: bool,
    /// OpenType `vhal` vertical alternate half-width metrics.
    pub has_vhal: bool,
    /// OpenType `vpal` vertical proportional alternate metrics.
    pub has_vpal: bool,
    /// OpenType `vkrn` vertical pair kerning.
    pub has_vkrn: bool,
    /// OpenType `vchw` vertical contextual half-width spacing.
    pub has_vchw: bool,
    /// OpenType `vkna` vertical kana alternates.
    pub has_vkna: bool,
    /// OpenType `halt` horizontal alternate half-width metrics.
    pub has_halt: bool,
    /// OpenType `palt` horizontal proportional alternate metrics.
    pub has_palt: bool,
    /// OpenType `chws` horizontal contextual half-width spacing.
    pub has_chws: bool,
    /// OpenType `kern` horizontal pair kerning.
    pub has_kern: bool,
    /// OpenType `ruby` ruby notation forms.
    pub has_ruby: bool,
    /// Total glyph count resolved across `maxp`, `CFF2` 32-bit CharStrings INDEX, and Beyond-64K `loca`.
    pub num_glyphs: u32,
    /// `true` when the face declares more than 65,535 glyphs (ISO/IEC 14496-22:2026 Beyond 64K).
    pub is_beyond_64k: bool,
}

/// Inspect OpenType format capabilities directly from raw TTF/OTF/TTC/OTC/WOFF/WOFF2 bytes.
pub fn inspect_font_capabilities(data: &[u8], face_index: u32) -> Option<FontFormatCapabilities> {
    let decoded_owned;
    let raw = if data.starts_with(b"wOFF") || data.starts_with(b"wOF2") {
        decoded_owned = decode_font_container(data.to_vec()).ok()?;
        decoded_owned.as_slice()
    } else {
        data
    };
    let font_ref = FontRef::from_index(raw, face_index).ok()?;
    let has_tag = |tag: &[u8; 4]| font_ref.data_for_tag(skrifa::Tag::new(tag)).is_some();

    let mut caps = FontFormatCapabilities {
        has_glyf: has_tag(b"glyf"),
        has_cff: has_tag(b"CFF "),
        has_cff2: has_tag(b"CFF2"),
        has_svg: has_tag(b"SVG "),
        has_sbix: has_tag(b"sbix"),
        has_cbdt: has_tag(b"CBDT") && has_tag(b"CBLC"),
        is_variable: has_tag(b"fvar"),
        has_vvar: has_tag(b"VVAR"),
        has_vhea: has_tag(b"vhea"),
        has_vmtx: has_tag(b"vmtx"),
        has_vorg: has_tag(b"VORG"),
        ..Default::default()
    };

    if let Some(colr) = font_ref.data_for_tag(skrifa::Tag::new(b"COLR")) {
        let bytes = colr.as_bytes();
        if bytes.len() >= 2 {
            let ver = u16::from_be_bytes([bytes[0], bytes[1]]);
            caps.has_colr_v0 = true;
            caps.has_colr_v1 = ver >= 1;
        }
    }
    if let Some(avar) = font_ref.data_for_tag(skrifa::Tag::new(b"avar")) {
        let bytes = avar.as_bytes();
        if bytes.len() >= 2 {
            let major = u16::from_be_bytes([bytes[0], bytes[1]]);
            caps.has_avar2 = major >= 2;
        }
    }

    let mut num_glyphs = font_ref
        .maxp()
        .ok()
        .map(|m| u32::from(m.num_glyphs()))
        .unwrap_or(0);
    if let Ok(head) = font_ref.head()
        && head.index_to_loc_format() == 1
        && let Some(loca) = font_ref.data_for_tag(skrifa::Tag::new(b"loca"))
    {
        let entries = loca.as_bytes().len() / 4;
        if entries > 1 {
            num_glyphs = num_glyphs.max((entries - 1) as u32);
        }
    }
    if let Some(cff2) = font_ref.data_for_tag(skrifa::Tag::new(b"CFF2"))
        && let Some(cff2_count) = parse_cff2_charstrings_count(cff2.as_bytes())
    {
        num_glyphs = num_glyphs.max(cff2_count);
    }
    caps.num_glyphs = num_glyphs;
    caps.is_beyond_64k = num_glyphs > u32::from(u16::MAX);

    let mut record_tag = |t: [u8; 4]| match &t {
        b"vert" => caps.has_vert = true,
        b"vrt2" => caps.has_vrt2 = true,
        b"vhal" => caps.has_vhal = true,
        b"vpal" => caps.has_vpal = true,
        b"vkrn" => caps.has_vkrn = true,
        b"vchw" => caps.has_vchw = true,
        b"vkna" => caps.has_vkna = true,
        b"halt" => caps.has_halt = true,
        b"palt" => caps.has_palt = true,
        b"chws" => caps.has_chws = true,
        b"kern" => caps.has_kern = true,
        b"ruby" => caps.has_ruby = true,
        _ => {}
    };
    if let Ok(gsub) = font_ref.gsub()
        && let Ok(fl) = gsub.feature_list()
    {
        for rec in fl.feature_records() {
            record_tag(rec.feature_tag().into_bytes());
        }
    }
    if let Ok(gpos) = font_ref.gpos()
        && let Ok(fl) = gpos.feature_list()
    {
        for rec in fl.feature_records() {
            record_tag(rec.feature_tag().into_bytes());
        }
    }
    if has_tag(b"kern") {
        caps.has_kern = true;
    }

    Some(caps)
}

/// Parse the 32-bit glyph count from a `CFF2` table's `CharStrings` INDEX (supporting Beyond 64K).
fn parse_cff2_charstrings_count(cff2: &[u8]) -> Option<u32> {
    if cff2.len() < 5 || cff2[0] != 2 {
        return None;
    }
    let header_size = usize::from(cff2[2]);
    let top_dict_len = usize::from(u16::from_be_bytes([cff2[3], cff2[4]]));
    let dict_end = header_size.checked_add(top_dict_len)?;
    let top_dict = cff2.get(header_size..dict_end)?;

    // Decode CFF2 Top DICT integer operands looking for operator 17 (CharStrings offset).
    let mut i = 0usize;
    let mut last_int: Option<i32> = None;
    let mut charstrings_off: Option<usize> = None;
    while i < top_dict.len() {
        let b0 = top_dict[i];
        match b0 {
            0..=21 => {
                if b0 == 12 {
                    i += 2;
                    last_int = None;
                } else {
                    if b0 == 17 {
                        charstrings_off = last_int.and_then(|v| usize::try_from(v).ok());
                        break;
                    }
                    i += 1;
                    last_int = None;
                }
            }
            28 => {
                if i + 2 >= top_dict.len() {
                    break;
                }
                last_int = Some(i32::from(i16::from_be_bytes([
                    top_dict[i + 1],
                    top_dict[i + 2],
                ])));
                i += 3;
            }
            29 => {
                if i + 4 >= top_dict.len() {
                    break;
                }
                last_int = Some(i32::from_be_bytes([
                    top_dict[i + 1],
                    top_dict[i + 2],
                    top_dict[i + 3],
                    top_dict[i + 4],
                ]));
                i += 5;
            }
            30 => {
                i += 1;
                while i < top_dict.len() {
                    let nib = top_dict[i];
                    i += 1;
                    if (nib & 0x0F) == 0x0F || (nib >> 4) == 0x0F {
                        break;
                    }
                }
                last_int = None;
            }
            32..=246 => {
                last_int = Some(i32::from(b0) - 139);
                i += 1;
            }
            247..=250 => {
                if i + 1 >= top_dict.len() {
                    break;
                }
                last_int = Some((i32::from(b0) - 247) * 256 + i32::from(top_dict[i + 1]) + 108);
                i += 2;
            }
            251..=254 => {
                if i + 1 >= top_dict.len() {
                    break;
                }
                last_int = Some(-(i32::from(b0) - 251) * 256 - i32::from(top_dict[i + 1]) - 108);
                i += 2;
            }
            _ => i += 1,
        }
    }
    let off = charstrings_off?;
    let count_bytes = cff2.get(off..off.checked_add(4)?)?;
    Some(u32::from_be_bytes([
        count_bytes[0],
        count_bytes[1],
        count_bytes[2],
        count_bytes[3],
    ]))
}

#[cfg(test)]
mod woff_tests {
    use super::*;
    use crate::css::parse_stylesheet;

    const MINIMAL_WOFF2_B64: &str = "d09GMgABAAAAAACgAAkAAAAAAYgAAABeAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACTKAAE2AiQDBMsEBCAFJAcgG+kA+B8JdgzlGyZl/CEOI/7ndm9/ZSAIS0ZrsBt6lT7z3ODQoyDxgEqDL97/ZIosvgoABA5ElODQXWga7OyCAPCe+qkPAACyGgCEujelkwUIQvKYSvoQE484z6YKCg==";

    fn pack_sfnt_to_woff1_uncompressed(sfnt: &[u8]) -> Vec<u8> {
        let num_tables = u16::from_be_bytes([sfnt[4], sfnt[5]]);
        let flavor = &sfnt[0..4];
        let dir_end = 12 + usize::from(num_tables) * 16;

        let mut tables = Vec::with_capacity(usize::from(num_tables));
        let mut total_sfnt_size = dir_end;
        for i in 0..usize::from(num_tables) {
            let rec = &sfnt[12 + i * 16..12 + (i + 1) * 16];
            let tag = &rec[0..4];
            let checksum = &rec[4..8];
            let offset = u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]]) as usize;
            let length = u32::from_be_bytes([rec[12], rec[13], rec[14], rec[15]]) as usize;
            let data = &sfnt[offset..offset + length];
            let padded_len = (length + 3) & !3;
            total_sfnt_size += padded_len;
            tables.push((tag, checksum, data, padded_len));
        }

        let woff_dir_start = 44usize;
        let mut data_offset = woff_dir_start + usize::from(num_tables) * 20;
        let total_len = data_offset + tables.iter().map(|t| t.3).sum::<usize>();

        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(b"wOFF");
        out.extend_from_slice(flavor);
        out.extend_from_slice(&(total_len as u32).to_be_bytes());
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // reserved
        out.extend_from_slice(&(total_sfnt_size as u32).to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes()); // majorVersion
        out.extend_from_slice(&0u16.to_be_bytes()); // minorVersion
        out.extend_from_slice(&[0u8; 20]); // metaOffset..privLength

        for &(tag, checksum, data, padded_len) in &tables {
            out.extend_from_slice(tag);
            out.extend_from_slice(&(data_offset as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes()); // compLength == origLength
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(checksum);
            data_offset += padded_len;
        }
        for &(_, _, data, padded_len) in &tables {
            out.extend_from_slice(data);
            out.resize(out.len() + (padded_len - data.len()), 0);
        }
        out
    }

    #[test]
    fn add_font_and_font_face_support_woff2_and_woff1() {
        let woff2_bytes = BASE64_STANDARD.decode(MINIMAL_WOFF2_B64).unwrap();
        let mut bundle = FontBundle::new();
        let id = bundle
            .add_font(FontRole::Regular, woff2_bytes, 0)
            .expect("WOFF2 font should decode and register");
        let entry = &bundle.faces()[id.0];
        assert_eq!(entry.units_per_em, 1000.0);
        assert!(entry.open_type_families.contains(&"testwoff2".to_owned()));

        // Re-wrap the decoded SFNT into WOFF1 and verify FontBundle decodes it identically.
        let woff1_bytes = pack_sfnt_to_woff1_uncompressed(&entry.data);
        let id1 = bundle
            .add_font(FontRole::Bold, woff1_bytes, 0)
            .expect("WOFF1 font should decode and register");
        assert_eq!(bundle.faces()[id1.0].units_per_em, 1000.0);
        assert!(
            bundle.faces()[id1.0]
                .open_type_families
                .contains(&"testwoff2".to_owned())
        );

        // Verify @font-face data:font/woff2;base64,... works through with_stylesheet_font_faces.
        let css = format!(
            "@font-face {{ font-family: \"EmbeddedWoff2\"; font-weight: 700; src: url(\"data:font/woff2;base64,{MINIMAL_WOFF2_B64}\") format(\"woff2\"); }}"
        );
        let sheet = parse_stylesheet(&css);
        let augmented = FontBundle::new().with_stylesheet_font_faces(&sheet);
        assert_eq!(augmented.len(), 1);
        assert_eq!(
            augmented.faces()[0].family.as_deref(),
            Some("embeddedwoff2")
        );
        assert_eq!(augmented.faces()[0].weight, 700);
    }

    #[test]
    fn invalid_woff_and_woff2_return_font_load_error() {
        let mut bundle = FontBundle::new();
        let err1 = bundle
            .add_font(FontRole::Regular, b"wOFFbad".to_vec(), 0)
            .unwrap_err();
        assert!(matches!(err1, TypesetError::FontLoad(_)));

        let err2 = bundle
            .add_font(FontRole::Regular, b"wOF2bad".to_vec(), 0)
            .unwrap_err();
        assert!(matches!(err2, TypesetError::FontLoad(_)));
    }
}
