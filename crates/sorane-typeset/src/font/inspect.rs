// SPDX-License-Identifier: MIT OR Apache-2.0

//! OpenType format capability inspection (`CFF2`, `COLR` v0/v1, Beyond-64K, CJK GSUB/GPOS),
//! glyph outline extraction, `COLR` paint command recording, and `usvg::fontdb` construction.

#[cfg(feature = "svg")]
use std::{collections::HashMap, sync::Arc};

use serde::Serialize;
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
    raw::TableProvider as _,
};

#[cfg(feature = "svg")]
use super::container::{container_has_opentype_table, validate_ttc_header_bounds};
use super::{
    FontBundle, FontId, FontRole, FontVariation, MAX_CHARMAP_CACHE_ENTRIES,
    container::decode_font_container, types::parse_font_family_list,
};

impl FontBundle {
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
            .shape_raw_cached(id, s, super::shaping::ShapeParams::horizontal(), None)
            .and_then(|g| g.first().map(|x| x.glyph_id))
            .unwrap_or(0);
        let v_gid = self
            .shape_raw_cached(id, s, super::shaping::ShapeParams::vertical(), None)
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
        if let Ok(cache) = self.cache.lock()
            && let Some(db) = cache.usvg_fontdb.as_ref()
        {
            return Arc::clone(db);
        }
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
        let arc = Arc::new(db);
        if let Ok(mut cache) = self.cache.lock() {
            cache.usvg_fontdb = Some(Arc::clone(&arc));
        }
        arc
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
