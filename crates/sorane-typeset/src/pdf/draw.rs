// SPDX-License-Identifier: MIT OR Apache-2.0

//! PDF `Surface` primitive drawing (`DrawItem` dispatch, SVG/raster embedding, variable-font
//! instantiation, path builders, and `COLR` v0/v1 vector glyph painting).

use std::{collections::BTreeMap, sync::Arc};

use krilla::{
    geom::{PathBuilder, Point, Rect, Size, Transform},
    image::Image,
    num::NormalizedF32,
    paint::{
        Fill, FillRule, LineCap, LineJoin, LinearGradient, RadialGradient, SpreadMethod, Stop,
    },
    surface::Surface,
    text::{Font, GlyphId, KrillaGlyph, Tag as FontTag},
};
#[cfg(feature = "svg")]
use krilla_svg::{SurfaceExt as _, SvgSettings};

use crate::{
    font::{FontBundle, FontVariation, ShapedGlyph},
    inline::PaintColor,
    layout::{DrawItem, ImageFormat, PathCommand},
};

use super::{
    color::{ColorRenderContext, build_krilla_gradient_stops, to_krilla_fill, to_krilla_stroke},
    pdfx4,
};

type VarFontCacheKey = (usize, Vec<([u8; 4], i32)>);
pub(super) type VarFontCache = BTreeMap<VarFontCacheKey, Font>;

/// Per-document deterministic caches reused across pages during PDF emission.
pub(super) struct PdfDrawCaches<'a> {
    pub(super) var_fonts: VarFontCache,
    #[cfg(feature = "svg")]
    pub(super) svgs: BTreeMap<&'a [u8], Option<usvg::Tree>>,
    pub(super) images: BTreeMap<(&'a [u8], u8), Option<Image>>,
}

impl PdfDrawCaches<'_> {
    pub(super) fn new() -> Self {
        Self {
            var_fonts: BTreeMap::new(),
            #[cfg(feature = "svg")]
            svgs: BTreeMap::new(),
            images: BTreeMap::new(),
        }
    }
}

/// Maximum distinct variable font instances cached/embedded per PDF document.
const MAX_VAR_FONT_INSTANCES: usize = 64;

pub(super) fn emit_prepress_sentinel(surface: &mut Surface<'_>, marker_id: u32) {
    let mut pb = PathBuilder::new();
    let x0 = pdfx4::PREPRESS_SENTINEL_X0;
    let y0 = pdfx4::PREPRESS_SENTINEL_Y0;
    let x1 = x0 + marker_id as f32;
    pb.move_to(x0, y0);
    pb.line_to(x1, y0);
    pb.line_to(x1, y0 + 1.0);
    pb.close();
    if let Some(path) = pb.finish() {
        surface.push_clip_path(&path, &FillRule::NonZero);
        surface.pop();
    }
}

pub(super) fn item_draws_content(item: &DrawItem) -> bool {
    match item {
        DrawItem::Rect { rect, fill, stroke }
        | DrawItem::RoundedRect {
            rect, fill, stroke, ..
        } => rect.w > 0.0 && rect.h > 0.0 && (fill.is_some() || stroke.is_some()),
        DrawItem::Line {
            x1,
            y1,
            x2,
            y2,
            width_pt,
            ..
        } => {
            x1.is_finite()
                && y1.is_finite()
                && x2.is_finite()
                && y2.is_finite()
                && width_pt.is_finite()
        }
        DrawItem::Path {
            commands,
            fill,
            stroke,
        } => !commands.is_empty() && (fill.is_some() || stroke.is_some()),
        DrawItem::TextRun {
            x,
            baseline_y,
            font_size_pt,
            rotation_deg,
            glyphs,
            ..
        } => {
            x.is_finite()
                && baseline_y.is_finite()
                && font_size_pt.is_finite()
                && *font_size_pt > 0.0
                && rotation_deg.is_finite()
                && !glyphs.is_empty()
        }
        DrawItem::Svg { rect, svg_bytes } => rect.w > 0.0 && rect.h > 0.0 && !svg_bytes.is_empty(),
        DrawItem::RasterImage { rect, data, .. } => {
            rect.w > 0.0 && rect.h > 0.0 && !data.is_empty()
        }
        DrawItem::LinearGradient { rect, stops, .. }
        | DrawItem::RadialGradient { rect, stops, .. } => {
            rect.w > 0.0 && rect.h > 0.0 && stops.len() >= 2
        }
        DrawItem::ClipPush { .. }
        | DrawItem::ClipPathPush { .. }
        | DrawItem::ClipPop
        | DrawItem::TransformPush { .. }
        | DrawItem::TransformPop
        | DrawItem::BlendModePush { .. }
        | DrawItem::BlendModePop
        | DrawItem::PrepressPush { .. }
        | DrawItem::PrepressPop => false,
    }
}

pub(super) fn build_krilla_glyphs(
    glyphs: &[ShapedGlyph],
    text: &str,
    font_size_pt: f32,
    skip_notdef: bool,
) -> Vec<KrillaGlyph> {
    if glyphs.is_empty() || !font_size_pt.is_finite() || font_size_pt <= 0.0 {
        return Vec::new();
    }
    let inv = 1.0 / font_size_pt;
    let text_len = text.len();

    // Fast path (~99.9% of runs): clusters are already non-decreasing, so each glyph's
    // cluster end is simply the next strictly larger cluster offset with zero heap allocations.
    let is_monotonic = glyphs.windows(2).all(|w| w[0].cluster <= w[1].cluster);
    if is_monotonic {
        let mut out = Vec::with_capacity(glyphs.len());
        let mut next_distinct_idx = 0usize;
        for (i, g) in glyphs.iter().enumerate() {
            if (skip_notdef && g.glyph_id == 0)
                || g.glyph_id > u32::from(u16::MAX)
                || !g.x_advance_pt.is_finite()
                || !g.y_advance_pt.is_finite()
                || !g.x_offset_pt.is_finite()
                || !g.y_offset_pt.is_finite()
            {
                continue;
            }
            let start = (g.cluster as usize).min(text_len);
            if next_distinct_idx <= i {
                next_distinct_idx = i + 1;
            }
            while next_distinct_idx < glyphs.len()
                && (glyphs[next_distinct_idx].cluster as usize).min(text_len) == start
            {
                next_distinct_idx += 1;
            }
            let end = glyphs
                .get(next_distinct_idx)
                .map_or(text_len, |ng| (ng.cluster as usize).min(text_len));
            let range =
                if start <= end && text.is_char_boundary(start) && text.is_char_boundary(end) {
                    start..end
                } else {
                    0..text_len
                };
            out.push(KrillaGlyph::new(
                GlyphId::new(g.glyph_id),
                g.x_advance_pt * inv,
                g.x_offset_pt * inv,
                g.y_offset_pt * inv,
                g.y_advance_pt * inv,
                range,
                None,
            ));
        }
        return out;
    }

    // Fallback for reordered/RTL runs: precompute sorted unique cluster start offsets.
    let mut clusters: Vec<usize> = glyphs
        .iter()
        .map(|g| (g.cluster as usize).min(text_len))
        .collect();
    clusters.sort_unstable();
    clusters.dedup();

    glyphs
        .iter()
        .filter(|g| {
            (!skip_notdef || g.glyph_id != 0)
                && g.glyph_id <= u32::from(u16::MAX)
                && g.x_advance_pt.is_finite()
                && g.y_advance_pt.is_finite()
                && g.x_offset_pt.is_finite()
                && g.y_offset_pt.is_finite()
        })
        .map(|g| {
            let start = (g.cluster as usize).min(text_len);
            let end = match clusters.binary_search(&start) {
                Ok(pos) => clusters.get(pos + 1).copied().unwrap_or(text_len),
                Err(_) => text_len,
            };
            let range =
                if start <= end && text.is_char_boundary(start) && text.is_char_boundary(end) {
                    start..end
                } else {
                    0..text_len
                };
            KrillaGlyph::new(
                GlyphId::new(g.glyph_id),
                g.x_advance_pt * inv,
                g.x_offset_pt * inv,
                g.y_offset_pt * inv,
                g.y_advance_pt * inv,
                range,
                None,
            )
        })
        .collect()
}

pub(super) fn push_circle_path(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32) {
    // 4-segment cubic Bezier approximation of a circle.
    const K: f32 = 0.552_284_8;
    let kr = K * r;
    pb.move_to(cx + r, cy);
    pb.cubic_to(cx + r, cy + kr, cx + kr, cy + r, cx, cy + r);
    pb.cubic_to(cx - kr, cy + r, cx - r, cy + kr, cx - r, cy);
    pb.cubic_to(cx - r, cy - kr, cx - kr, cy - r, cx, cy - r);
    pb.cubic_to(cx + kr, cy - r, cx + r, cy - kr, cx + r, cy);
    pb.close();
}

pub(super) fn push_rounded_rect_path(
    pb: &mut PathBuilder,
    rect: crate::layout::RectPt,
    radius_pt: f32,
) {
    let r = radius_pt.max(0.0).min(rect.w * 0.5).min(rect.h * 0.5);
    if r <= 0.05 {
        if let Some(rr) = Rect::from_xywh(rect.x, rect.y, rect.w, rect.h) {
            pb.push_rect(rr);
        }
        return;
    }
    const K: f32 = 0.552_284_8;
    let kr = K * r;
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.w;
    let y1 = rect.y + rect.h;

    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - r + kr, y0, x1, y0 + r - kr, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + kr, x1 - r + kr, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + r - kr, y1, x0, y1 - r + kr, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.cubic_to(x0, y0 + r - kr, x0 + r - kr, y0, x0 + r, y0);
    pb.close();
}

pub(super) fn resolve_krilla_font(
    font_id: usize,
    variations: &[FontVariation],
    fonts: &FontBundle,
    krilla_fonts: &[Font],
    var_font_cache: &mut VarFontCache,
) -> Option<Font> {
    let base = krilla_fonts.get(font_id)?;
    if variations.is_empty() {
        return Some(base.clone());
    }
    let key_coords: Vec<([u8; 4], i32)> = variations
        .iter()
        .map(|v| (v.tag, (v.value * 16.0).round() as i32))
        .collect();
    let cache_key = (font_id, key_coords);
    if let Some(cached) = var_font_cache.get(&cache_key) {
        return Some(cached.clone());
    }
    if var_font_cache.len() >= MAX_VAR_FONT_INSTANCES {
        return Some(base.clone());
    }
    let face = fonts.faces().get(font_id)?;
    let krilla_coords: Vec<(FontTag, f32)> = variations
        .iter()
        .map(|v| (FontTag::new(&v.tag), v.value))
        .collect();
    let inst = Font::new_variable(
        Arc::clone(&face.data).into(),
        face.face_index,
        &krilla_coords,
    )
    .unwrap_or_else(|| base.clone());
    var_font_cache.insert(cache_key, inst.clone());
    Some(inst)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_item_onto_surface<'a>(
    surface: &mut Surface<'_>,
    item: &'a DrawItem,
    color_ctx: ColorRenderContext<'_>,
    fonts: &FontBundle,
    krilla_fonts: &[Font],
    caches: &mut PdfDrawCaches<'a>,
    is_validated: bool,
    #[cfg(feature = "svg")] usvg_fontdb: &std::sync::Arc<usvg::fontdb::Database>,
    #[cfg(feature = "svg")] svg_settings: SvgSettings,
) {
    match item {
        DrawItem::Rect { rect, fill, stroke } => {
            // `krilla::surface::Surface::draw_path` falls back to a solid black fill
            // when both `fill` and `stroke` are `None`. Skip unpainted rectangles.
            if rect.w > 0.0 && rect.h > 0.0 && (fill.is_some() || stroke.is_some()) {
                let mut pb = PathBuilder::new();
                if let Some(r) = Rect::from_xywh(rect.x, rect.y, rect.w, rect.h) {
                    pb.push_rect(r);
                    if let Some(path) = pb.finish() {
                        surface.set_fill(fill.as_ref().map(|c| to_krilla_fill(c, color_ctx)));
                        surface.set_stroke(
                            stroke
                                .as_ref()
                                .map(|(c, w)| to_krilla_stroke(c, *w, color_ctx)),
                        );
                        surface.draw_path(&path);
                    }
                }
            }
        }
        DrawItem::RoundedRect {
            rect,
            radius_pt,
            fill,
            stroke,
        } => {
            if rect.w > 0.0 && rect.h > 0.0 && (fill.is_some() || stroke.is_some()) {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, *rect, *radius_pt);
                if let Some(path) = pb.finish() {
                    surface.set_fill(fill.as_ref().map(|c| to_krilla_fill(c, color_ctx)));
                    surface.set_stroke(
                        stroke
                            .as_ref()
                            .map(|(c, w)| to_krilla_stroke(c, *w, color_ctx)),
                    );
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::Line {
            x1,
            y1,
            x2,
            y2,
            color,
            width_pt,
        } => {
            if x1.is_finite()
                && y1.is_finite()
                && x2.is_finite()
                && y2.is_finite()
                && width_pt.is_finite()
            {
                let mut pb = PathBuilder::new();
                pb.move_to(*x1, *y1);
                pb.line_to(*x2, *y2);
                if let Some(path) = pb.finish() {
                    surface.set_fill(None);
                    surface.set_stroke(Some(to_krilla_stroke(color, *width_pt, color_ctx)));
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::Path {
            commands,
            fill,
            stroke,
        } => {
            if !commands.is_empty() && (fill.is_some() || stroke.is_some()) {
                let mut pb = PathBuilder::new();
                let mut all_finite = true;
                for cmd in commands {
                    match cmd {
                        PathCommand::MoveTo { x, y } if x.is_finite() && y.is_finite() => {
                            pb.move_to(*x, *y);
                        }
                        PathCommand::LineTo { x, y } if x.is_finite() && y.is_finite() => {
                            pb.line_to(*x, *y);
                        }
                        PathCommand::CubicTo {
                            cx1,
                            cy1,
                            cx2,
                            cy2,
                            x,
                            y,
                        } if cx1.is_finite()
                            && cy1.is_finite()
                            && cx2.is_finite()
                            && cy2.is_finite()
                            && x.is_finite()
                            && y.is_finite() =>
                        {
                            pb.cubic_to(*cx1, *cy1, *cx2, *cy2, *x, *y);
                        }
                        PathCommand::Close => pb.close(),
                        _ => {
                            all_finite = false;
                            break;
                        }
                    }
                }
                if all_finite && let Some(path) = pb.finish() {
                    surface.set_fill(fill.as_ref().map(|c| to_krilla_fill(c, color_ctx)));
                    surface.set_stroke(stroke.as_ref().map(|(c, w)| {
                        let mut s = to_krilla_stroke(c, *w, color_ctx);
                        s.line_cap = LineCap::Round;
                        s.line_join = LineJoin::Miter;
                        s.miter_limit = 4.0;
                        s
                    }));
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::TextRun {
            x,
            baseline_y,
            font_id,
            font_size_pt,
            color,
            text,
            glyphs,
            rotation_deg,
            font_variations,
            ..
        } => {
            if x.is_finite()
                && baseline_y.is_finite()
                && font_size_pt.is_finite()
                && *font_size_pt > 0.0
                && rotation_deg.is_finite()
                && let Some(font) = resolve_krilla_font(
                    font_id.0,
                    font_variations,
                    fonts,
                    krilla_fonts,
                    &mut caches.var_fonts,
                )
                && !glyphs.is_empty()
            {
                let has_beyond_64k = glyphs.iter().any(|g| g.glyph_id > u32::from(u16::MAX));
                let has_colr_table = fonts.has_colr_table(*font_id);
                if !has_beyond_64k && !has_colr_table {
                    let kg = build_krilla_glyphs(glyphs, text, *font_size_pt, is_validated);
                    if !kg.is_empty() {
                        surface.set_fill(Some(to_krilla_fill(color, color_ctx)));
                        surface.set_stroke(None);
                        if rotation_deg.abs() > 0.01 {
                            surface.push_transform(&Transform::from_rotate_at(
                                *rotation_deg,
                                *x,
                                *baseline_y,
                            ));
                            surface.draw_glyphs(
                                Point::from_xy(*x, *baseline_y),
                                &kg,
                                font,
                                text,
                                *font_size_pt,
                                false,
                            );
                            surface.pop();
                        } else {
                            surface.draw_glyphs(
                                Point::from_xy(*x, *baseline_y),
                                &kg,
                                font,
                                text,
                                *font_size_pt,
                                false,
                            );
                        }
                    }
                } else {
                    // Beyond 64K (ISO/IEC 14496-22:2026) & OpenType COLR v0/v1 color glyph bridge:
                    // draw normal <= 65535 monochrome glyphs via CIDFont, paint COLR v0/v1 color
                    // glyphs via `skrifa::color::ColorPainter`, and render > 65535 glyphs as outlines.
                    let fg_rgba = color.to_rgba_fallback();
                    let fg_arr = [fg_rgba.r, fg_rgba.g, fg_rgba.b, fg_rgba.a];
                    let colr_cmds: Vec<Option<Vec<crate::font::ColrGlyphCmd>>> = if has_colr_table {
                        glyphs
                            .iter()
                            .map(|g| {
                                fonts.extract_colr_glyph_commands(
                                    *font_id,
                                    g.glyph_id,
                                    *font_size_pt,
                                    fg_arr,
                                    font_variations,
                                )
                            })
                            .collect()
                    } else {
                        vec![None; glyphs.len()]
                    };
                    let rotated = rotation_deg.abs() > 0.01;
                    if rotated {
                        surface.push_transform(&Transform::from_rotate_at(
                            *rotation_deg,
                            *x,
                            *baseline_y,
                        ));
                    }
                    let mut cur_x = *x;
                    let mut cur_y = *baseline_y;
                    let mut idx = 0usize;
                    while idx < glyphs.len() {
                        if glyphs[idx].glyph_id <= u32::from(u16::MAX) && colr_cmds[idx].is_none() {
                            let start = idx;
                            while idx < glyphs.len()
                                && glyphs[idx].glyph_id <= u32::from(u16::MAX)
                                && colr_cmds[idx].is_none()
                            {
                                idx += 1;
                            }
                            let chunk = &glyphs[start..idx];
                            let kg = build_krilla_glyphs(chunk, text, *font_size_pt, is_validated);
                            if !kg.is_empty() {
                                surface.set_fill(Some(to_krilla_fill(color, color_ctx)));
                                surface.set_stroke(None);
                                surface.draw_glyphs(
                                    Point::from_xy(cur_x, cur_y),
                                    &kg,
                                    font.clone(),
                                    text,
                                    *font_size_pt,
                                    false,
                                );
                            }
                            for g in chunk {
                                cur_x += g.x_advance_pt;
                                cur_y -= g.y_advance_pt;
                            }
                        } else if let Some(ref cmds) = colr_cmds[idx] {
                            let g = &glyphs[idx];
                            let ox = cur_x + g.x_offset_pt;
                            let oy = cur_y - g.y_offset_pt;
                            draw_colr_glyph_commands(
                                surface,
                                ox,
                                oy,
                                *font_size_pt,
                                cmds,
                                color_ctx,
                            );
                            cur_x += g.x_advance_pt;
                            cur_y -= g.y_advance_pt;
                            idx += 1;
                        } else {
                            let g = &glyphs[idx];
                            if let Some(cmds) = fonts.glyph_outline_commands(
                                *font_id,
                                g.glyph_id,
                                *font_size_pt,
                                font_variations,
                            ) && !cmds.is_empty()
                            {
                                let ox = cur_x + g.x_offset_pt;
                                let oy = cur_y - g.y_offset_pt;
                                let mut pb = PathBuilder::new();
                                for cmd in cmds {
                                    match cmd {
                                        crate::font::GlyphOutlineCommand::MoveTo(px, py) => {
                                            pb.move_to(ox + px, oy - py);
                                        }
                                        crate::font::GlyphOutlineCommand::LineTo(px, py) => {
                                            pb.line_to(ox + px, oy - py);
                                        }
                                        crate::font::GlyphOutlineCommand::QuadTo(
                                            cx,
                                            cy,
                                            px,
                                            py,
                                        ) => {
                                            pb.quad_to(ox + cx, oy - cy, ox + px, oy - py);
                                        }
                                        crate::font::GlyphOutlineCommand::CurveTo(
                                            cx0,
                                            cy0,
                                            cx1,
                                            cy1,
                                            px,
                                            py,
                                        ) => {
                                            pb.cubic_to(
                                                ox + cx0,
                                                oy - cy0,
                                                ox + cx1,
                                                oy - cy1,
                                                ox + px,
                                                oy - py,
                                            );
                                        }
                                        crate::font::GlyphOutlineCommand::Close => {
                                            pb.close();
                                        }
                                    }
                                }
                                if let Some(path) = pb.finish() {
                                    surface.set_fill(Some(to_krilla_fill(color, color_ctx)));
                                    surface.set_stroke(None);
                                    surface.draw_path(&path);
                                }
                            }
                            cur_x += g.x_advance_pt;
                            cur_y -= g.y_advance_pt;
                            idx += 1;
                        }
                    }
                    if rotated {
                        surface.pop();
                    }
                }
            }
        }
        #[cfg(feature = "svg")]
        DrawItem::Svg { rect, svg_bytes } => {
            let cached = caches.svgs.entry(svg_bytes.as_slice()).or_insert_with(|| {
                crate::svg_compat::parse_hardened_svg_tree(svg_bytes, usvg_fontdb.clone())
            });
            if let Some(svg_tree) = cached.as_ref()
                && let Some(size) = Size::from_wh(rect.w.max(1.0), rect.h.max(1.0))
            {
                surface.push_transform(&Transform::from_translate(rect.x, rect.y));
                surface.draw_svg(svg_tree, size, svg_settings);
                surface.pop();
            }
        }
        #[cfg(not(feature = "svg"))]
        DrawItem::Svg { .. } => {}
        DrawItem::RasterImage { rect, data, format } => {
            let fmt_key: u8 = match format {
                ImageFormat::Png => 0,
                ImageFormat::Jpeg => 1,
                ImageFormat::Webp => 2,
            };
            let interpolate = !is_validated;
            let cached = caches
                .images
                .entry((data.as_slice(), fmt_key))
                .or_insert_with(|| {
                    let img = match format {
                        ImageFormat::Png => Image::from_png(data.clone().into(), interpolate),
                        ImageFormat::Jpeg => Image::from_jpeg(data.clone().into(), interpolate),
                        ImageFormat::Webp => Image::from_webp(data.clone().into(), interpolate),
                    };
                    img.ok()
                });
            if let Some(image) = cached.clone()
                && let Some(size) = Size::from_wh(rect.w.max(1.0), rect.h.max(1.0))
            {
                surface.push_transform(&Transform::from_translate(rect.x, rect.y));
                surface.draw_image(image, size);
                surface.pop();
            }
        }
        DrawItem::LinearGradient {
            rect,
            radius_pt,
            x1,
            y1,
            x2,
            y2,
            stops,
        } => {
            if rect.w > 0.0
                && rect.h > 0.0
                && stops.len() >= 2
                && x1.is_finite()
                && y1.is_finite()
                && x2.is_finite()
                && y2.is_finite()
            {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, *rect, *radius_pt);
                if let Some(path) = pb.finish() {
                    let krilla_stops = build_krilla_gradient_stops(stops, color_ctx);
                    let grad = LinearGradient {
                        x1: *x1,
                        y1: *y1,
                        x2: *x2,
                        y2: *y2,
                        transform: Transform::identity(),
                        spread_method: SpreadMethod::Pad,
                        stops: krilla_stops,
                        anti_alias: true,
                    };
                    surface.set_fill(Some(Fill {
                        paint: grad.into(),
                        opacity: NormalizedF32::ONE,
                        rule: FillRule::NonZero,
                    }));
                    surface.set_stroke(None);
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::RadialGradient {
            rect,
            radius_pt,
            fx,
            fy,
            fr,
            cx,
            cy,
            cr,
            stops,
        } => {
            if rect.w > 0.0
                && rect.h > 0.0
                && stops.len() >= 2
                && fx.is_finite()
                && fy.is_finite()
                && fr.is_finite()
                && cx.is_finite()
                && cy.is_finite()
                && cr.is_finite()
                && *cr > 0.0
            {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, *rect, *radius_pt);
                if let Some(path) = pb.finish() {
                    let krilla_stops = build_krilla_gradient_stops(stops, color_ctx);
                    let grad = RadialGradient {
                        fx: *fx,
                        fy: *fy,
                        fr: fr.max(0.0),
                        cx: *cx,
                        cy: *cy,
                        cr: *cr,
                        transform: Transform::identity(),
                        spread_method: SpreadMethod::Pad,
                        stops: krilla_stops,
                        anti_alias: true,
                    };
                    surface.set_fill(Some(Fill {
                        paint: grad.into(),
                        opacity: NormalizedF32::ONE,
                        rule: FillRule::NonZero,
                    }));
                    surface.set_stroke(None);
                    surface.draw_path(&path);
                }
            }
        }
        DrawItem::ClipPush { .. }
        | DrawItem::ClipPathPush { .. }
        | DrawItem::ClipPop
        | DrawItem::TransformPush { .. }
        | DrawItem::TransformPop
        | DrawItem::BlendModePush { .. }
        | DrawItem::BlendModePop
        | DrawItem::PrepressPush { .. }
        | DrawItem::PrepressPop => {}
    }
}

/// Paint OpenType `COLR` v0/v1 vector glyph commands (in Y-up `pt` coordinates) onto `surface`,
/// honoring `color_ctx` (CMM RGB→CMYK separation & single-plate proofs).
pub(super) fn draw_colr_glyph_commands(
    surface: &mut Surface<'_>,
    ox: f32,
    oy: f32,
    font_size_pt: f32,
    cmds: &[crate::font::ColrGlyphCmd],
    color_ctx: ColorRenderContext<'_>,
) {
    use crate::{
        font::{ColrBrush, ColrExtend, ColrGlyphCmd, ColrStop, GlyphOutlineCommand},
        inline::ColorRgba,
        layout::GradientStop,
    };

    let build_outline_path = |outline: &[GlyphOutlineCommand]| -> Option<krilla::geom::Path> {
        let mut pb = PathBuilder::new();
        for cmd in outline {
            match *cmd {
                GlyphOutlineCommand::MoveTo(px, py) => pb.move_to(px, py),
                GlyphOutlineCommand::LineTo(px, py) => pb.line_to(px, py),
                GlyphOutlineCommand::QuadTo(cx, cy, px, py) => pb.quad_to(cx, cy, px, py),
                GlyphOutlineCommand::CurveTo(cx0, cy0, cx1, cy1, px, py) => {
                    pb.cubic_to(cx0, cy0, cx1, cy1, px, py);
                }
                GlyphOutlineCommand::Close => pb.close(),
            }
        }
        pb.finish()
    };

    let to_spread = |ext: ColrExtend| -> SpreadMethod {
        match ext {
            ColrExtend::Pad => SpreadMethod::Pad,
            ColrExtend::Repeat => SpreadMethod::Repeat,
            ColrExtend::Reflect => SpreadMethod::Reflect,
        }
    };

    let to_grad_stops = |stops: &[ColrStop]| -> Vec<Stop> {
        let gs: Vec<GradientStop> = stops
            .iter()
            .map(|s| GradientStop {
                offset: s.offset,
                color: ColorRgba {
                    r: s.rgba[0],
                    g: s.rgba[1],
                    b: s.rgba[2],
                    a: s.rgba[3],
                },
                paint: None,
            })
            .collect();
        build_krilla_gradient_stops(&gs, color_ctx)
    };

    let brush_to_fill = |brush: &ColrBrush| -> Option<Fill> {
        match brush {
            ColrBrush::Solid([r, g, b, a]) => {
                if *a == 0 {
                    return None;
                }
                let paint = PaintColor::Rgba(ColorRgba {
                    r: *r,
                    g: *g,
                    b: *b,
                    a: *a,
                });
                Some(to_krilla_fill(&paint, color_ctx))
            }
            ColrBrush::LinearGradient {
                p0,
                p1,
                stops,
                extend,
            } => {
                if stops.len() < 2 {
                    return None;
                }
                let grad = LinearGradient {
                    x1: p0[0],
                    y1: p0[1],
                    x2: p1[0],
                    y2: p1[1],
                    transform: Transform::identity(),
                    spread_method: to_spread(*extend),
                    stops: to_grad_stops(stops),
                    anti_alias: true,
                };
                Some(Fill {
                    paint: grad.into(),
                    opacity: NormalizedF32::ONE,
                    rule: FillRule::NonZero,
                })
            }
            ColrBrush::RadialGradient {
                c0,
                r0,
                c1,
                r1,
                stops,
                extend,
            } => {
                if stops.len() < 2 {
                    return None;
                }
                let grad = RadialGradient {
                    fx: c0[0],
                    fy: c0[1],
                    fr: r0.max(0.0),
                    cx: c1[0],
                    cy: c1[1],
                    cr: r1.max(0.01),
                    transform: Transform::identity(),
                    spread_method: to_spread(*extend),
                    stops: to_grad_stops(stops),
                    anti_alias: true,
                };
                Some(Fill {
                    paint: grad.into(),
                    opacity: NormalizedF32::ONE,
                    rule: FillRule::NonZero,
                })
            }
        }
    };

    // Enter glyph local space with Y pointing upward (`y_pdf = oy - y_glyph`).
    surface.push_transform(&Transform::from_row(1.0, 0.0, 0.0, -1.0, ox, oy));
    let mut transform_depth = 0usize;
    let mut clip_stack: Vec<bool> = Vec::new();

    for cmd in cmds {
        match cmd {
            ColrGlyphCmd::PushTransform([xx, yx, xy, yy, dx, dy]) => {
                if xx.is_finite()
                    && yx.is_finite()
                    && xy.is_finite()
                    && yy.is_finite()
                    && dx.is_finite()
                    && dy.is_finite()
                {
                    surface.push_transform(&Transform::from_row(*xx, *yx, *xy, *yy, *dx, *dy));
                    transform_depth += 1;
                }
            }
            ColrGlyphCmd::PopTransform => {
                if transform_depth > 0 {
                    surface.pop();
                    transform_depth -= 1;
                }
            }
            ColrGlyphCmd::PushClipOutline(outline) => {
                if let Some(path) = build_outline_path(outline) {
                    surface.push_clip_path(&path, &FillRule::NonZero);
                    clip_stack.push(true);
                } else {
                    clip_stack.push(false);
                }
            }
            ColrGlyphCmd::PushClipBox(x_min, y_min, x_max, y_max) => {
                let w = (x_max - x_min).max(0.0);
                let h = (y_max - y_min).max(0.0);
                if let Some(rect) = Rect::from_xywh(*x_min, *y_min, w, h) {
                    let mut pb = PathBuilder::new();
                    pb.push_rect(rect);
                    if let Some(path) = pb.finish() {
                        surface.push_clip_path(&path, &FillRule::NonZero);
                        clip_stack.push(true);
                    } else {
                        clip_stack.push(false);
                    }
                } else {
                    clip_stack.push(false);
                }
            }
            ColrGlyphCmd::PopClip => {
                if let Some(pushed) = clip_stack.pop()
                    && pushed
                {
                    surface.pop();
                }
            }
            ColrGlyphCmd::Fill(brush) => {
                let pad = font_size_pt.max(12.0) * 3.0;
                if let Some(fill) = brush_to_fill(brush)
                    && let Some(rect) = Rect::from_xywh(-pad, -pad, pad * 2.0, pad * 2.0)
                {
                    let mut pb = PathBuilder::new();
                    pb.push_rect(rect);
                    if let Some(path) = pb.finish() {
                        surface.set_fill(Some(fill));
                        surface.set_stroke(None);
                        surface.draw_path(&path);
                    }
                }
            }
            ColrGlyphCmd::FillOutline(outline, brush) => {
                if let Some(fill) = brush_to_fill(brush)
                    && let Some(path) = build_outline_path(outline)
                {
                    surface.set_fill(Some(fill));
                    surface.set_stroke(None);
                    surface.draw_path(&path);
                }
            }
        }
    }

    while let Some(pushed) = clip_stack.pop() {
        if pushed {
            surface.pop();
        }
    }
    for _ in 0..transform_depth {
        surface.pop();
    }
    surface.pop();
}
