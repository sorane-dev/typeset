// SPDX-License-Identifier: MIT OR Apache-2.0

//! Explicit, deterministic font bundle and `harfrust` text shaping (zero system font scanning).

mod container;
mod inspect;
mod shaping;
mod types;

pub use inspect::{
    ColrBrush, ColrExtend, ColrGlyphCmd, ColrStop, FontFormatCapabilities, GlyphOutlineCommand,
    inspect_font_capabilities,
};
pub(crate) use types::parse_css_font_weight;
pub use types::{
    FontAxisInfo, FontFaceEntry, FontFaceMetricsOverride, FontId, FontMetrics, FontRole,
    FontVariation, OpenTypeFeature, ShapedGlyph, ShapedGlyphRun, canonicalize_features,
    canonicalize_variations, normalize_font_family_name, parse_font_family_list,
    parse_font_feature_settings, parse_font_variation_settings, parse_unicode_range,
};

use container::{
    collection_face_count, container_has_opentype_table, decode_font_container,
    decode_font_container_bounded, infer_role_for_named_font, validate_ttc_header_bounds,
};
use types::{
    MAX_FONT_FACE_DATA_BYTES, MAX_FONT_FACE_RULES, MAX_FONT_FACE_TOTAL_BYTES,
    extract_opentype_families, is_generic_family_keyword, normalize_unicode_ranges,
    parse_css_baseline_shift_em, parse_css_font_style_italic, parse_css_percentage_ratio,
    parse_font_face_src, role_default_style, styled_role_priority,
};

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
    raw::TableProvider as _,
};

use crate::{TypesetError, css::Stylesheet};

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
type SimpleShapeLangBuckets = HashMap<String, SimpleShapeMap>;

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
    #[cfg(feature = "svg")]
    usvg_fontdb: Option<Arc<usvg::fontdb::Database>>,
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
        #[cfg(feature = "svg")]
        {
            self.usvg_fontdb = None;
        }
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
}
