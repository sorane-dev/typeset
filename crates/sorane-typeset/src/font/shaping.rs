// SPDX-License-Identifier: MIT OR Apache-2.0

//! `harfrust` text shaping, deterministic glyph run caching, and [`ShapingSession`] handle reuse.

use std::{str::FromStr, sync::Arc};

use skrifa::FontRef;

use super::{
    CachedRawGlyph, FontBundle, FontFaceEntry, FontId, FontVariation, MAX_CACHED_SHAPE_TEXT_BYTES,
    MAX_SHAPE_CACHE_ENTRIES, OpenTypeFeature, ShapeCacheKey, ShapedGlyph, ShapedGlyphRun,
    ShapingSession, canonicalize_features, canonicalize_variations,
};

impl FontBundle {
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

    pub(super) fn shape_raw_cached(
        &self,
        id: FontId,
        text: &str,
        params: ShapeParams<'_>,
        preparsed_shaper: Option<&harfrust::ShaperFont<'_, '_>>,
    ) -> Option<Arc<[CachedRawGlyph]>> {
        let ShapeParams {
            vertical,
            rtl,
            lang,
            features,
            variations,
        } = params;
        let hr_font = self.hr_fonts.get(id.0)?;
        if text.is_empty() {
            return None;
        }
        let is_simple = features.is_empty() && variations.is_empty();
        let can_cache_text = text.len() <= MAX_CACHED_SHAPE_TEXT_BYTES;
        if is_simple {
            let flags = u8::from(vertical) | (u8::from(rtl) << 1);
            let trimmed_lang = lang.map(str::trim).filter(|s| !s.is_empty());
            let mut lang_stack = [0u8; 32];
            let lang_heap: String;
            let lang_str: &str = match trimmed_lang {
                None => "",
                Some(s) if s.is_ascii() && s.len() <= lang_stack.len() => {
                    for (dst, &src) in lang_stack.iter_mut().zip(s.as_bytes()) {
                        *dst = src.to_ascii_lowercase();
                    }
                    std::str::from_utf8(&lang_stack[..s.len()]).unwrap_or("")
                }
                Some(s) => {
                    lang_heap = s.to_ascii_lowercase();
                    lang_heap.as_str()
                }
            };
            let lang_opt = (!lang_str.is_empty()).then_some(lang_str);
            if can_cache_text
                && let Ok(mut cache) = self.cache.lock()
                && let Some(raw) = cache
                    .simple_shapes
                    .get(&(id, flags))
                    .and_then(|buckets| buckets.get(lang_str))
                    .and_then(|m| m.get(text))
                    .cloned()
            {
                cache.shape_hits += 1;
                return Some(raw);
            }
            let raw = match preparsed_shaper {
                Some(s) => Self::shape_raw_with_shaper(s, text, vertical, rtl, lang_opt, &[]),
                None => {
                    let owned_shaper = harfrust::ShaperFont::new(hr_font);
                    Self::shape_raw_with_shaper(&owned_shaper, text, vertical, rtl, lang_opt, &[])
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
                    let map = match buckets.get_mut(lang_str) {
                        Some(m) => m,
                        None => buckets.entry(lang_str.to_owned()).or_default(),
                    };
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

    fn shape_cached_inner(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        params: ShapeParams<'_>,
        preparsed_shaper: Option<&harfrust::ShaperFont<'_, '_>>,
    ) -> ShapedGlyphRun {
        let Some(entry) = self.faces.get(id.0) else {
            return ShapedGlyphRun {
                font_id: id,
                glyphs: Vec::new(),
                advance_pt: 0.0,
            };
        };
        let Some(raw) = self.shape_raw_cached(id, text, params, preparsed_shaper) else {
            return ShapedGlyphRun {
                font_id: id,
                glyphs: Vec::new(),
                advance_pt: 0.0,
            };
        };
        Self::scale_cached_run(id, entry, &raw, font_size_pt, params.vertical)
    }

    fn measure_advance_inner(
        &self,
        id: FontId,
        text: &str,
        font_size_pt: f32,
        params: ShapeParams<'_>,
        letter_spacing_pt: f32,
        preparsed_shaper: Option<&harfrust::ShaperFont<'_, '_>>,
    ) -> f32 {
        let Some(entry) = self.faces.get(id.0) else {
            return 0.0;
        };
        if text.is_empty() {
            return 0.0;
        }
        let scale = font_size_pt / entry.units_per_em;
        let compute_advance = |raw: &[CachedRawGlyph]| -> f32 {
            if letter_spacing_pt.abs() <= 0.001 {
                let mut advance_pt = 0.0_f32;
                for g in raw {
                    advance_pt += g.x_advance as f32 * scale;
                }
                advance_pt
            } else {
                raw.iter()
                    .map(|g| (g.x_advance as f32 * scale + letter_spacing_pt).max(0.0))
                    .sum()
            }
        };

        // Fast path: on a simple-shaping cache hit, compute advance directly from the
        // borrowed slice without atomic Arc::clone / Arc::drop overhead.
        if params.features.is_empty()
            && params.variations.is_empty()
            && text.len() <= MAX_CACHED_SHAPE_TEXT_BYTES
        {
            let flags = u8::from(params.vertical) | (u8::from(params.rtl) << 1);
            let trimmed_lang = params.lang.map(str::trim).filter(|s| !s.is_empty());
            let mut lang_stack = [0u8; 32];
            let lang_heap: String;
            let lang_str: &str = match trimmed_lang {
                None => "",
                Some(s) if s.is_ascii() && s.len() <= lang_stack.len() => {
                    for (dst, &src) in lang_stack.iter_mut().zip(s.as_bytes()) {
                        *dst = src.to_ascii_lowercase();
                    }
                    std::str::from_utf8(&lang_stack[..s.len()]).unwrap_or("")
                }
                Some(s) => {
                    lang_heap = s.to_ascii_lowercase();
                    lang_heap.as_str()
                }
            };
            if let Ok(mut cache) = self.cache.lock()
                && let Some(raw) = cache
                    .simple_shapes
                    .get(&(id, flags))
                    .and_then(|buckets| buckets.get(lang_str))
                    .and_then(|m| m.get(text))
            {
                let adv = compute_advance(raw);
                cache.shape_hits += 1;
                return adv;
            }
        }

        let Some(raw) = self.shape_raw_cached(id, text, params, preparsed_shaper) else {
            return 0.0;
        };
        compute_advance(&raw)
    }

    /// Shape a font-homogeneous UTF-8 string using `harfrust` (with deterministic memoization).
    pub fn shape_run(&self, id: FontId, text: &str, font_size_pt: f32) -> ShapedGlyphRun {
        self.shape_cached_inner(id, text, font_size_pt, ShapeParams::horizontal(), None)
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
            ShapeParams {
                features,
                ..ShapeParams::horizontal()
            },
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
            ShapeParams {
                vertical: false,
                rtl,
                lang: None,
                features,
                variations,
            },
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
            ShapeParams {
                vertical: false,
                rtl,
                lang,
                features,
                variations,
            },
            None,
        )
    }

    /// Shape a font-homogeneous UTF-8 string vertically (`Direction::TopToBottom` + OpenType `vert` GSUB).
    ///
    /// Returned glyph offsets/advances follow `harfrust` / `krilla` convention (negative `y_advance_pt`
    /// moves downward along the column), while [`ShapedGlyphRun::advance_pt`] reports the positive
    /// downward vertical span in points (`pt`).
    pub fn shape_run_vertical(&self, id: FontId, text: &str, font_size_pt: f32) -> ShapedGlyphRun {
        self.shape_cached_inner(id, text, font_size_pt, ShapeParams::vertical(), None)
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
            ShapeParams {
                features,
                ..ShapeParams::vertical()
            },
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
            ShapeParams {
                vertical: true,
                rtl: false,
                lang: None,
                features,
                variations,
            },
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
            ShapeParams {
                vertical: true,
                rtl: false,
                lang,
                features,
                variations,
            },
            None,
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct ShapeParams<'a> {
    pub vertical: bool,
    pub rtl: bool,
    pub lang: Option<&'a str>,
    pub features: &'a [OpenTypeFeature],
    pub variations: &'a [FontVariation],
}

impl ShapeParams<'static> {
    pub(super) const fn horizontal() -> Self {
        Self {
            vertical: false,
            rtl: false,
            lang: None,
            features: &[],
            variations: &[],
        }
    }

    pub(super) const fn vertical() -> Self {
        Self {
            vertical: true,
            rtl: false,
            lang: None,
            features: &[],
            variations: &[],
        }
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
            ShapeParams {
                features,
                ..ShapeParams::horizontal()
            },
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
            ShapeParams {
                features,
                ..ShapeParams::vertical()
            },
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
            ShapeParams {
                vertical: false,
                rtl,
                lang,
                features,
                variations,
            },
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
            ShapeParams {
                vertical: false,
                rtl,
                lang,
                features,
                variations,
            },
            letter_spacing_pt,
            shaper,
        )
    }
}
