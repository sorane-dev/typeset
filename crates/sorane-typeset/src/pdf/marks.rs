// SPDX-License-Identifier: MIT OR Apache-2.0

//! Prepress print marks (Western crop/registration, Japanese double tonbo, color bars, page slug)
//! and DTP / TAC heatmap proofing overlays.

use std::collections::BTreeMap;

use krilla::{
    color::{
        Color, cmyk, rgb,
        separation::{self, SeparationColorant, SeparationSpace},
    },
    geom::{PathBuilder, Point, Rect},
    num::NormalizedF32,
    paint::{Fill, FillRule, LineCap, Stroke, StrokeDash},
    surface::Surface,
    text::Font,
};

use crate::{
    font::FontBundle,
    inline::PaintColor,
    layout::{DrawItem, FragmentTree, vertical_advance},
    style::{MarkStyle, OverprintMode},
};

use super::{
    ColorRenderContext, JP_TONBO_LEN_PT, JP_TONBO_STROKE_PT, MM_TO_PT, PrepressOptions,
    build_krilla_glyphs, push_circle_path, push_rounded_rect_path, registration_krilla_color,
    resolve_cmyk_channels, to_krilla_fill, to_krilla_stroke,
};

pub(super) struct SpotSwatch {
    name: String,
    fallback_rgb: crate::inline::ColorRgba,
    fallback_cmyk: Option<[u8; 4]>,
}

pub(super) fn collect_document_spots(tree: &FragmentTree) -> Vec<SpotSwatch> {
    let mut map: BTreeMap<String, (crate::inline::ColorRgba, Option<[u8; 4]>)> = BTreeMap::new();
    let mut visit = |c: &PaintColor| {
        if let PaintColor::Spot {
            name,
            fallback,
            fallback_cmyk,
            ..
        } = c
        {
            map.entry(name.clone())
                .or_insert((*fallback, *fallback_cmyk));
        }
    };
    for page in &tree.pages {
        for ti in &page.items {
            match &ti.item {
                DrawItem::Rect { fill, stroke, .. }
                | DrawItem::RoundedRect { fill, stroke, .. }
                | DrawItem::Path { fill, stroke, .. } => {
                    if let Some(f) = fill {
                        visit(f);
                    }
                    if let Some((s, _)) = stroke {
                        visit(s);
                    }
                }
                DrawItem::Line { color, .. } | DrawItem::TextRun { color, .. } => visit(color),
                _ => {}
            }
        }
    }
    map.into_iter()
        .map(|(name, (fallback_rgb, fallback_cmyk))| SpotSwatch {
            name,
            fallback_rgb,
            fallback_cmyk,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_print_marks(
    surface: &mut Surface<'_>,
    marks: crate::style::PageMarks,
    style: MarkStyle,
    fold_marks_x: &[f32],
    offset: f32,
    bleed: f32,
    trim_w: f32,
    trim_h: f32,
    media_w: f32,
    media_h: f32,
    ctx: ColorRenderContext<'_>,
    prepress: &PrepressOptions,
    spots: &[SpotSwatch],
    page_info_text: Option<&str>,
    fonts: &FontBundle,
    krilla_fonts: &[Font],
    is_validated: bool,
) {
    let reg_color = registration_krilla_color(ctx.cmyk_capable);
    let stroke_w = match style {
        MarkStyle::Japanese => JP_TONBO_STROKE_PT,
        MarkStyle::Western => 0.35,
    };
    let stroke = Stroke {
        paint: reg_color.clone().into(),
        width: stroke_w,
        opacity: NormalizedF32::ONE,
        line_cap: LineCap::Butt,
        ..Default::default()
    };

    let x0 = offset;
    let x1 = offset + trim_w;
    let y0 = offset;
    let y1 = offset + trim_h;
    let mut pb = PathBuilder::new();

    match style {
        MarkStyle::Western => {
            if marks.crop {
                let gap = bleed + 2.0;
                let len = 12.0_f32;

                // Top-left
                pb.move_to(x0 - gap - len, y0);
                pb.line_to(x0 - gap, y0);
                pb.move_to(x0, y0 - gap - len);
                pb.line_to(x0, y0 - gap);

                // Top-right
                pb.move_to(x1 + gap, y0);
                pb.line_to(x1 + gap + len, y0);
                pb.move_to(x1, y0 - gap - len);
                pb.line_to(x1, y0 - gap);

                // Bottom-left
                pb.move_to(x0 - gap - len, y1);
                pb.line_to(x0 - gap, y1);
                pb.move_to(x0, y1 + gap);
                pb.line_to(x0, y1 + gap + len);

                // Bottom-right
                pb.move_to(x1 + gap, y1);
                pb.line_to(x1 + gap + len, y1);
                pb.move_to(x1, y1 + gap);
                pb.line_to(x1, y1 + gap + len);
            }

            if marks.cross {
                let r = 3.0_f32;
                let arm = 5.0_f32;
                let pad_half = (offset - bleed) * 0.5;
                let centers = [
                    (media_w * 0.5, pad_half),
                    (media_w * 0.5, media_h - pad_half),
                    (pad_half, media_h * 0.5),
                    (media_w - pad_half, media_h * 0.5),
                ];
                for (cx, cy) in centers {
                    push_circle_path(&mut pb, cx, cy, r);
                    pb.move_to(cx - arm, cy);
                    pb.line_to(cx + arm, cy);
                    pb.move_to(cx, cy - arm);
                    pb.line_to(cx, cy + arm);
                }
            }
        }
        MarkStyle::Japanese => {
            let len = JP_TONBO_LEN_PT;
            if marks.crop {
                if bleed > 0.01 {
                    let b = bleed;
                    // Top-left double L-shaped corner tonbo (inner trim + outer bleed)
                    pb.move_to(x0 - b - len, y0);
                    pb.line_to(x0 - b, y0);
                    pb.move_to(x0 - b, y0 - b - len);
                    pb.line_to(x0 - b, y0);
                    pb.move_to(x0, y0 - b - len);
                    pb.line_to(x0, y0 - b);
                    pb.move_to(x0 - b - len, y0 - b);
                    pb.line_to(x0, y0 - b);

                    // Top-right
                    pb.move_to(x1 + b, y0);
                    pb.line_to(x1 + b + len, y0);
                    pb.move_to(x1 + b, y0 - b - len);
                    pb.line_to(x1 + b, y0);
                    pb.move_to(x1, y0 - b - len);
                    pb.line_to(x1, y0 - b);
                    pb.move_to(x1, y0 - b);
                    pb.line_to(x1 + b + len, y0 - b);

                    // Bottom-left
                    pb.move_to(x0 - b - len, y1);
                    pb.line_to(x0 - b, y1);
                    pb.move_to(x0 - b, y1);
                    pb.line_to(x0 - b, y1 + b + len);
                    pb.move_to(x0, y1 + b);
                    pb.line_to(x0, y1 + b + len);
                    pb.move_to(x0 - b - len, y1 + b);
                    pb.line_to(x0, y1 + b);

                    // Bottom-right
                    pb.move_to(x1 + b, y1);
                    pb.line_to(x1 + b + len, y1);
                    pb.move_to(x1 + b, y1);
                    pb.line_to(x1 + b, y1 + b + len);
                    pb.move_to(x1, y1 + b);
                    pb.line_to(x1, y1 + b + len);
                    pb.move_to(x1, y1 + b);
                    pb.line_to(x1 + b + len, y1 + b);
                } else {
                    // Bleed == 0 fallback: single-line corner marks offset 3mm outside trim box.
                    let gap = 3.0 * MM_TO_PT;
                    let slen = len - gap;
                    // Top-left
                    pb.move_to(x0 - gap - slen, y0);
                    pb.line_to(x0 - gap, y0);
                    pb.move_to(x0, y0 - gap - slen);
                    pb.line_to(x0, y0 - gap);
                    // Top-right
                    pb.move_to(x1 + gap, y0);
                    pb.line_to(x1 + gap + slen, y0);
                    pb.move_to(x1, y0 - gap - slen);
                    pb.line_to(x1, y0 - gap);
                    // Bottom-left
                    pb.move_to(x0 - gap - slen, y1);
                    pb.line_to(x0 - gap, y1);
                    pb.move_to(x0, y1 + gap);
                    pb.line_to(x0, y1 + gap + slen);
                    // Bottom-right
                    pb.move_to(x1 + gap, y1);
                    pb.line_to(x1 + gap + slen, y1);
                    pb.move_to(x1, y1 + gap);
                    pb.line_to(x1, y1 + gap + slen);
                }
            }

            if marks.cross {
                let b = bleed;
                let d_c = b + len * 0.5;
                let s_long_h = (12.0 * MM_TO_PT).min((trim_w * 0.25).max(3.0 * MM_TO_PT));
                let s_long_v = (12.0 * MM_TO_PT).min((trim_h * 0.25).max(3.0 * MM_TO_PT));
                let r_c = 1.5 * MM_TO_PT;
                let mx = x0 + trim_w * 0.5;
                let my = y0 + trim_h * 0.5;
                let center_has_fold = fold_marks_x
                    .iter()
                    .any(|&fx| (fx - trim_w * 0.5).abs() < 0.5);

                // Top center tonbo
                let tc_y = y0 - d_c;
                pb.move_to(mx - s_long_h, tc_y);
                pb.line_to(mx + s_long_h, tc_y);
                if !center_has_fold {
                    pb.move_to(mx, y0 - b - len);
                    pb.line_to(mx, y0 - b);
                }
                push_circle_path(&mut pb, mx, tc_y, r_c);

                // Bottom center tonbo
                let bc_y = y1 + d_c;
                pb.move_to(mx - s_long_h, bc_y);
                pb.line_to(mx + s_long_h, bc_y);
                if !center_has_fold {
                    pb.move_to(mx, y1 + b);
                    pb.line_to(mx, y1 + b + len);
                }
                push_circle_path(&mut pb, mx, bc_y, r_c);

                // Left center tonbo
                let lc_x = x0 - d_c;
                pb.move_to(lc_x, my - s_long_v);
                pb.line_to(lc_x, my + s_long_v);
                pb.move_to(x0 - b - len, my);
                pb.line_to(x0 - b, my);
                push_circle_path(&mut pb, lc_x, my, r_c);

                // Right center tonbo
                let rc_x = x1 + d_c;
                pb.move_to(rc_x, my - s_long_v);
                pb.line_to(rc_x, my + s_long_v);
                pb.move_to(x1 + b, my);
                pb.line_to(x1 + b + len, my);
                push_circle_path(&mut pb, rc_x, my, r_c);
            }
        }
    }

    if let Some(path) = pb.finish() {
        surface.set_fill(None);
        surface.set_stroke(Some(stroke));
        surface.draw_path(&path);
    }

    // Registration-color dashed spine fold/crease marks (折りトンボ) strictly outside /BleedBox.
    if !fold_marks_x.is_empty() && offset > bleed + 2.0 {
        let mut fold_pb = PathBuilder::new();
        let (gap, len) = match style {
            MarkStyle::Japanese => (bleed, JP_TONBO_LEN_PT.min((offset - bleed).max(0.0))),
            MarkStyle::Western => (bleed + 2.0, 12.0_f32.min((offset - bleed - 2.0).max(0.0))),
        };
        if len > 0.5 {
            for &fx in fold_marks_x {
                if fx > 0.0 && fx < trim_w {
                    let x = x0 + fx;
                    fold_pb.move_to(x, y0 - gap - len);
                    fold_pb.line_to(x, y0 - gap);
                    fold_pb.move_to(x, y1 + gap);
                    fold_pb.line_to(x, y1 + gap + len);
                }
            }
        }
        if let Some(path) = fold_pb.finish() {
            let fold_stroke = Stroke {
                paint: reg_color.clone().into(),
                width: stroke_w,
                opacity: NormalizedF32::ONE,
                line_cap: LineCap::Butt,
                dash: Some(StrokeDash {
                    array: vec![3.0, 2.0],
                    offset: 0.0,
                }),
                ..Default::default()
            };
            surface.set_fill(None);
            surface.set_stroke(Some(fold_stroke));
            surface.draw_path(&path);
        }
    }

    // Optional CMYK + spot color bars placed in the top mark margin left of center tonbo.
    if prepress.color_bars {
        let patch = 3.5 * MM_TO_PT;
        let start_x = x0 + 2.0 * MM_TO_PT;
        let max_x = x0 + trim_w * 0.5 - 15.0 * MM_TO_PT;
        let bar_y = (y0 - bleed - 6.5 * MM_TO_PT).max(1.5 * MM_TO_PT);
        let mut swatches: Vec<Color> = if ctx.cmyk_capable {
            vec![
                cmyk::Color::new(255, 0, 0, 0).into(),
                cmyk::Color::new(0, 255, 0, 0).into(),
                cmyk::Color::new(0, 0, 255, 0).into(),
                cmyk::Color::new(0, 0, 0, 255).into(),
                cmyk::Color::new(128, 0, 0, 0).into(),
                cmyk::Color::new(0, 128, 0, 0).into(),
                cmyk::Color::new(0, 0, 128, 0).into(),
                cmyk::Color::new(0, 0, 0, 128).into(),
            ]
        } else {
            vec![
                rgb::Color::new(0, 174, 239).into(),
                rgb::Color::new(236, 0, 140).into(),
                rgb::Color::new(255, 242, 0).into(),
                rgb::Color::new(0, 0, 0).into(),
            ]
        };
        for sp in spots {
            let alt = if ctx.cmyk_capable
                && let Some([c, m, y, k]) = sp.fallback_cmyk
            {
                cmyk::Color::new(c, m, y, k).into()
            } else {
                rgb::Color::new(sp.fallback_rgb.r, sp.fallback_rgb.g, sp.fallback_rgb.b).into()
            };
            let space = SeparationSpace::new(SeparationColorant::Custom(sp.name.clone()), alt);
            swatches.push(separation::Color::new(255, space).into());
        }
        let border_stroke = Stroke {
            paint: reg_color.clone().into(),
            width: 0.25,
            opacity: NormalizedF32::ONE,
            ..Default::default()
        };
        for (i, swatch_col) in swatches.into_iter().enumerate() {
            let px = start_x + (i as f32) * patch;
            if px + patch > max_x {
                break;
            }
            if let Some(r) = Rect::from_xywh(px, bar_y, patch, patch) {
                let mut spb = PathBuilder::new();
                spb.push_rect(r);
                if let Some(path) = spb.finish() {
                    surface.set_fill(Some(Fill {
                        paint: swatch_col.into(),
                        opacity: NormalizedF32::ONE,
                        rule: FillRule::NonZero,
                    }));
                    surface.set_stroke(Some(border_stroke.clone()));
                    surface.draw_path(&path);
                }
            }
        }
    }

    // Optional registration-color page info slug in the bottom mark margin.
    if prepress.page_info
        && let Some(info_text) = page_info_text
        && !info_text.is_empty()
        && let Some(font) = krilla_fonts.first()
    {
        let slug_size = 5.5_f32;
        let run = fonts.shape_run(crate::font::FontId(0), info_text, slug_size);
        let kg = build_krilla_glyphs(&run.glyphs, info_text, slug_size, is_validated);
        if !kg.is_empty() {
            let slug_x = x0 + 2.0 * MM_TO_PT;
            let slug_y = (y1 + bleed + 7.0 * MM_TO_PT).min(media_h - 1.5 * MM_TO_PT);
            surface.set_fill(Some(Fill {
                paint: reg_color.into(),
                opacity: NormalizedF32::ONE,
                rule: FillRule::NonZero,
            }));
            surface.set_stroke(None);
            surface.draw_glyphs(
                Point::from_xy(slug_x, slug_y),
                &kg,
                font.clone(),
                info_text,
                slug_size,
                false,
            );
        }
    }
}

pub(super) fn draw_layout_debug_overlay(
    surface: &mut Surface<'_>,
    page_frag: &crate::layout::PageFragment,
    trim_w: f32,
    trim_h: f32,
    color_ctx: ColorRenderContext<'_>,
) {
    use crate::{inline::ColorRgba, layout::RectPt};
    let cyan_guide = if color_ctx.cmyk_capable {
        PaintColor::Cmyk {
            c: 255,
            m: 0,
            y: 0,
            k: 0,
            a: 180,
        }
    } else {
        PaintColor::Rgba(ColorRgba {
            r: 0,
            g: 170,
            b: 220,
            a: 180,
        })
    };
    let cyan_grid = if color_ctx.cmyk_capable {
        PaintColor::Cmyk {
            c: 255,
            m: 0,
            y: 0,
            k: 0,
            a: 90,
        }
    } else {
        PaintColor::Rgba(ColorRgba {
            r: 0,
            g: 170,
            b: 220,
            a: 90,
        })
    };
    let overflow_fill = if color_ctx.cmyk_capable {
        PaintColor::Cmyk {
            c: 0,
            m: 255,
            y: 0,
            k: 0,
            a: 46,
        }
    } else {
        PaintColor::Rgba(ColorRgba {
            r: 230,
            g: 20,
            b: 90,
            a: 46,
        })
    };
    let overflow_stroke = if color_ctx.cmyk_capable {
        PaintColor::Cmyk {
            c: 0,
            m: 255,
            y: 0,
            k: 0,
            a: 230,
        }
    } else {
        PaintColor::Rgba(ColorRgba {
            r: 220,
            g: 10,
            b: 80,
            a: 230,
        })
    };

    let content_x = page_frag.margin_pt.left;
    let content_y = page_frag.margin_pt.top;
    let content_w = (trim_w - page_frag.margin_pt.left - page_frag.margin_pt.right).max(1.0);
    let content_h = (trim_h - page_frag.margin_pt.top - page_frag.margin_pt.bottom).max(1.0);

    // 1. Margin / content area dashed frame.
    let mut frame_pb = PathBuilder::new();
    push_rounded_rect_path(
        &mut frame_pb,
        RectPt {
            x: content_x,
            y: content_y,
            w: content_w,
            h: content_h,
        },
        0.0,
    );
    if let Some(path) = frame_pb.finish() {
        let mut stroke = to_krilla_stroke(&cyan_guide, 0.4, color_ctx);
        stroke.dash = Some(StrokeDash {
            array: vec![3.0, 2.0],
            offset: 0.0,
        });
        surface.set_fill(None);
        surface.set_stroke(Some(stroke));
        surface.draw_path(&path);
    }

    // 2. Active baseline grid hairlines.
    if let Some(pitch) = page_frag.baseline_grid_pt.filter(|p| *p >= 4.0) {
        let mut grid_pb = PathBuilder::new();
        let bottom = content_y + content_h;
        let mut y = content_y + pitch * 0.75;
        let mut guard = 0usize;
        while y <= bottom + 0.25 && guard < 400 {
            grid_pb.move_to(content_x, y);
            grid_pb.line_to(content_x + content_w, y);
            y += pitch;
            guard += 1;
        }
        if let Some(path) = grid_pb.finish() {
            surface.set_fill(None);
            surface.set_stroke(Some(to_krilla_stroke(&cyan_grid, 0.25, color_ctx)));
            surface.draw_path(&path);
        }
    }

    // 3. Overflow highlight markers.
    for rect in crate::layout::find_page_overflow_rects(page_frag) {
        let mut pb = PathBuilder::new();
        push_rounded_rect_path(&mut pb, rect, 0.0);
        if let Some(path) = pb.finish() {
            surface.set_fill(Some(to_krilla_fill(&overflow_fill, color_ctx)));
            surface.set_stroke(Some(to_krilla_stroke(&overflow_stroke, 0.75, color_ctx)));
            surface.draw_path(&path);
        }
    }
}

/// Draw a non-destructive Total Area Coverage (TAC) & overprint visual proof heatmap overlay.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_tac_heatmap_overlay(
    surface: &mut Surface<'_>,
    page_frag: &crate::layout::PageFragment,
    trim_w: f32,
    color_ctx: ColorRenderContext<'_>,
    prepress: &PrepressOptions,
    fonts: &FontBundle,
    krilla_fonts: &[Font],
    is_validated: bool,
) {
    use crate::{inline::ColorRgba, layout::RectPt};

    let overlay_ctx = ColorRenderContext {
        separation_plate: None,
        ..color_ctx
    };
    let warn_fill = PaintColor::Rgba(ColorRgba {
        r: 245,
        g: 165,
        b: 0,
        a: 85,
    });
    let warn_stroke = PaintColor::Rgba(ColorRgba {
        r: 215,
        g: 120,
        b: 0,
        a: 230,
    });
    let err_fill = PaintColor::Rgba(ColorRgba {
        r: 220,
        g: 20,
        b: 20,
        a: 95,
    });
    let err_stroke = PaintColor::Rgba(ColorRgba {
        r: 190,
        g: 0,
        b: 0,
        a: 245,
    });
    let op_stroke = PaintColor::Rgba(ColorRgba {
        r: 0,
        g: 155,
        b: 75,
        a: 210,
    });

    let paint_tac_pct = |p: &PaintColor| -> u16 {
        let [c, m, y, k] = resolve_cmyk_channels(p, color_ctx);
        let sum = u32::from(c) + u32::from(m) + u32::from(y) + u32::from(k);
        ((sum as f32 / 255.0) * 100.0).round() as u16
    };

    let mut page_max_tac: u16 = 0;
    let mut op_stack: Vec<OverprintMode> = Vec::new();

    for tagged in &page_frag.items {
        if let DrawItem::PrepressPush { overprint, .. } = &tagged.item {
            op_stack.push(*overprint);
            continue;
        }
        if matches!(&tagged.item, DrawItem::PrepressPop) {
            op_stack.pop();
            continue;
        }
        let cur_op = op_stack.last().copied().unwrap_or(OverprintMode::Auto);
        let (bbox, max_item_tac) = match &tagged.item {
            DrawItem::Rect { rect, fill, stroke }
            | DrawItem::RoundedRect {
                rect, fill, stroke, ..
            } => {
                let mut t = 0u16;
                if let Some(f) = fill {
                    t = t.max(paint_tac_pct(f));
                }
                if let Some((sc, _)) = stroke {
                    t = t.max(paint_tac_pct(sc));
                }
                (Some(*rect), t)
            }
            DrawItem::TextRun {
                x,
                baseline_y,
                font_size_pt,
                advance_pt,
                color,
                rotation_deg,
                glyphs,
                ..
            } => {
                let t = paint_tac_pct(color);
                let rect = if vertical_advance(*rotation_deg, glyphs) {
                    RectPt {
                        x: *x - *font_size_pt * 0.5,
                        y: *baseline_y,
                        w: *font_size_pt,
                        h: advance_pt.max(*font_size_pt),
                    }
                } else {
                    RectPt {
                        x: *x,
                        y: *baseline_y - *font_size_pt * 0.85,
                        w: advance_pt.max(*font_size_pt * 0.5),
                        h: *font_size_pt * 1.1,
                    }
                };
                (Some(rect), t)
            }
            DrawItem::LinearGradient { rect, stops, .. }
            | DrawItem::RadialGradient { rect, stops, .. } => {
                let t = stops
                    .iter()
                    .map(|s| paint_tac_pct(&s.effective_paint()))
                    .max()
                    .unwrap_or(0);
                (Some(*rect), t)
            }
            _ => (None, 0),
        };
        page_max_tac = page_max_tac.max(max_item_tac);
        if let Some(rect) = bbox
            && rect.w > 0.0
            && rect.h > 0.0
        {
            if max_item_tac > prepress.tac_error_pct {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, rect, 0.0);
                if let Some(path) = pb.finish() {
                    surface.set_fill(Some(to_krilla_fill(&err_fill, overlay_ctx)));
                    surface.set_stroke(Some(to_krilla_stroke(&err_stroke, 0.9, overlay_ctx)));
                    surface.draw_path(&path);
                }
            } else if max_item_tac > prepress.tac_warning_pct {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, rect, 0.0);
                if let Some(path) = pb.finish() {
                    surface.set_fill(Some(to_krilla_fill(&warn_fill, overlay_ctx)));
                    surface.set_stroke(Some(to_krilla_stroke(&warn_stroke, 0.75, overlay_ctx)));
                    surface.draw_path(&path);
                }
            }
            if matches!(
                cur_op,
                OverprintMode::Fill | OverprintMode::Stroke | OverprintMode::All
            ) {
                let mut pb = PathBuilder::new();
                push_rounded_rect_path(&mut pb, rect, 0.0);
                if let Some(path) = pb.finish() {
                    let mut st = to_krilla_stroke(&op_stroke, 0.6, overlay_ctx);
                    st.dash = Some(StrokeDash {
                        array: vec![2.5, 1.5],
                        offset: 0.0,
                    });
                    surface.set_fill(None);
                    surface.set_stroke(Some(st));
                    surface.draw_path(&path);
                }
            }
        }
    }

    // Legend banner in top trim margin.
    let legend = format!(
        "TAC HEATMAP  Warn >{}% (Amber)  Err >{}% (Red)  Overprint (Green)  Page Max: {}%",
        prepress.tac_warning_pct, prepress.tac_error_pct, page_max_tac
    );
    let banner_rect = RectPt {
        x: 6.0,
        y: 4.0,
        w: (trim_w - 12.0).max(40.0),
        h: 11.0,
    };
    let mut pb = PathBuilder::new();
    push_rounded_rect_path(&mut pb, banner_rect, 2.0);
    if let Some(path) = pb.finish() {
        let bg = PaintColor::Rgba(ColorRgba {
            r: 25,
            g: 25,
            b: 28,
            a: 215,
        });
        surface.set_fill(Some(to_krilla_fill(&bg, overlay_ctx)));
        surface.set_stroke(None);
        surface.draw_path(&path);
    }
    if let Some(fid) = fonts.select_font_for_char_family('A', None, false, false, false)
        && let Some(kfont) = krilla_fonts.get(fid.0)
    {
        let shaped = fonts.shape_run(fid, &legend, 6.5);
        let glyphs = build_krilla_glyphs(&shaped.glyphs, &legend, 6.5, is_validated);
        let white = PaintColor::Rgba(ColorRgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        });
        surface.set_fill(Some(to_krilla_fill(&white, overlay_ctx)));
        surface.set_stroke(None);
        surface.draw_glyphs(
            Point::from_xy(10.0, 11.8),
            &glyphs,
            kfont.clone(),
            &legend,
            6.5,
            false,
        );
    }
}
