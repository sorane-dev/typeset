// SPDX-License-Identifier: MIT OR Apache-2.0

//! MathML box emission and decorated text run emission (underline, strikethrough, emphasis, shadows).

use super::*;

/// Convert a laid-out [`MathBox`] into [`TaggedDrawItem`] primitives at `(origin_x, baseline_y)`.
///
/// Text runs keep `tag` so accessibility and footnote text extraction stay accurate;
/// geometric rules, rectangles, and vector paths are tagged as [`SemanticTag::Artifact`].
pub(in crate::layout) fn emit_math_box(
    items: &mut Vec<TaggedDrawItem>,
    math: &MathBox,
    origin_x: f32,
    baseline_y: f32,
    tag: &SemanticTag,
    href: Option<&str>,
) {
    let formula_tag = if matches!(
        tag,
        SemanticTag::Artifact
            | SemanticTag::Formula { .. }
            | SemanticTag::Footnote
            | SemanticTag::StructuredTableCell(_)
    ) {
        tag.clone()
    } else {
        let mut alt = String::new();
        for prim in &math.primitives {
            if let MathPrimitive::TextRun { text, .. } = prim {
                let t = text.trim();
                if !t.is_empty() {
                    if !alt.is_empty() {
                        alt.push(' ');
                    }
                    alt.push_str(t);
                }
            }
        }
        if alt.is_empty() {
            alt.push_str("Formula");
        }
        SemanticTag::Formula { alt }
    };
    for prim in &math.primitives {
        match prim {
            MathPrimitive::TextRun {
                x,
                baseline_y: by,
                font_id,
                font_size_pt,
                color,
                text,
                glyphs,
                advance_pt,
            } => {
                items.push(TaggedDrawItem {
                    tag: formula_tag.clone(),
                    item: DrawItem::TextRun {
                        x: origin_x + x,
                        baseline_y: baseline_y + by,
                        font_id: *font_id,
                        font_size_pt: *font_size_pt,
                        color: color.clone(),
                        text: text.clone(),
                        glyphs: glyphs.clone(),
                        advance_pt: *advance_pt,
                        rotation_deg: 0.0,
                        href: href.map(str::to_owned),
                        font_variations: Vec::new(),
                        lang: None,
                    },
                });
            }
            MathPrimitive::Line {
                x1,
                y1,
                x2,
                y2,
                color,
                width_pt,
            } => {
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Line {
                        x1: origin_x + x1,
                        y1: baseline_y + y1,
                        x2: origin_x + x2,
                        y2: baseline_y + y2,
                        color: color.clone(),
                        width_pt: *width_pt,
                    },
                });
            }
            MathPrimitive::Rect {
                x,
                y,
                w,
                h,
                fill,
                stroke,
            } => {
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Rect {
                        rect: RectPt {
                            x: origin_x + x,
                            y: baseline_y + y,
                            w: *w,
                            h: *h,
                        },
                        fill: fill.clone(),
                        stroke: stroke.clone(),
                    },
                });
            }
            MathPrimitive::Path {
                commands,
                fill,
                stroke,
            } => {
                let mapped = commands
                    .iter()
                    .map(|cmd| match *cmd {
                        MathPathCmd::MoveTo { x, y } => PathCommand::MoveTo {
                            x: origin_x + x,
                            y: baseline_y + y,
                        },
                        MathPathCmd::LineTo { x, y } => PathCommand::LineTo {
                            x: origin_x + x,
                            y: baseline_y + y,
                        },
                        MathPathCmd::CubicTo {
                            cx1,
                            cy1,
                            cx2,
                            cy2,
                            x,
                            y,
                        } => PathCommand::CubicTo {
                            cx1: origin_x + cx1,
                            cy1: baseline_y + cy1,
                            cx2: origin_x + cx2,
                            cy2: baseline_y + cy2,
                            x: origin_x + x,
                            y: baseline_y + y,
                        },
                        MathPathCmd::Close => PathCommand::Close,
                    })
                    .collect();
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Path {
                        commands: mapped,
                        fill: fill.clone(),
                        stroke: stroke.clone(),
                    },
                });
            }
        }
    }
}

/// Emit a positioned run with optional inline background/border chip and underline/line-through lines.
pub(in crate::layout) fn push_decorated_run(
    items: &mut Vec<TaggedDrawItem>,
    run: &crate::inline::PositionedRun,
    x_origin: f32,
    baseline_y: f32,
    tag: &SemanticTag,
) {
    let needs_prepress =
        run.overprint != crate::style::OverprintMode::Auto || run.processing_step.is_some();
    if needs_prepress {
        items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: DrawItem::PrepressPush {
                overprint: run.overprint,
                processing_step: run.processing_step.clone(),
            },
        });
    }
    push_decorated_run_inner(items, run, x_origin, baseline_y, tag);
    if needs_prepress {
        items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: DrawItem::PrepressPop,
        });
    }
}

pub(in crate::layout) fn push_decorated_run_inner(
    items: &mut Vec<TaggedDrawItem>,
    run: &crate::inline::PositionedRun,
    x_origin: f32,
    baseline_y: f32,
    tag: &SemanticTag,
) {
    let x = x_origin + run.inline_offset_pt;
    let by = baseline_y + run.baseline_shift_pt;
    if let Some(ref ruby) = run.inline_ruby {
        let fs = run.font_size_pt;
        let paint = run.effective_paint();
        if (run.inline_bg.is_some() || run.inline_border.is_some()) && ruby.width_pt > 0.0 {
            let radius = if run.inline_border.is_some() {
                2.0
            } else {
                0.0
            };
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: make_rect_item(
                    RectPt {
                        x: x - 1.2,
                        y: by - ruby.ascent_pt - 0.5,
                        w: ruby.width_pt + 2.4,
                        h: ruby.ascent_pt + ruby.descent_pt + 1.0,
                    },
                    radius,
                    run.inline_bg.clone(),
                    run.inline_border.clone().map(|c| (c, 0.5)),
                ),
            });
        }
        for br in &ruby.base_runs {
            items.push(TaggedDrawItem {
                tag: tag.clone(),
                item: DrawItem::TextRun {
                    x: x + br.x_pt,
                    baseline_y: by + br.y_offset_pt,
                    font_id: br.font_id,
                    font_size_pt: br.font_size_pt,
                    color: br.color.clone(),
                    text: br.text.clone(),
                    glyphs: br.glyphs.clone(),
                    advance_pt: br.advance_pt,
                    rotation_deg: 0.0,
                    href: run.href.clone(),
                    font_variations: run.font_variations.clone(),
                    lang: run.lang.clone(),
                },
            });
        }
        for rr in &ruby.ruby_runs {
            items.push(TaggedDrawItem {
                tag: tag.clone(),
                item: DrawItem::TextRun {
                    x: x + rr.x_pt,
                    baseline_y: by + rr.y_offset_pt,
                    font_id: rr.font_id,
                    font_size_pt: rr.font_size_pt,
                    color: rr.color.clone(),
                    text: rr.text.clone(),
                    glyphs: rr.glyphs.clone(),
                    advance_pt: rr.advance_pt,
                    rotation_deg: 0.0,
                    href: run.href.clone(),
                    font_variations: Vec::new(),
                    lang: run.lang.clone(),
                },
            });
        }
        if let Some(ref emph) = run.emphasis_mark {
            let emph_paint = emph.color.as_ref().unwrap_or(&paint);
            for br in &ruby.base_runs {
                let mut gx = x + br.x_pt;
                let mut idx = 0usize;
                while idx < br.glyphs.len() {
                    let cluster = br.glyphs[idx].cluster;
                    let mut cluster_adv = 0.0_f32;
                    while idx < br.glyphs.len() && br.glyphs[idx].cluster == cluster {
                        cluster_adv += br.glyphs[idx].x_advance_pt;
                        idx += 1;
                    }
                    let ch = br
                        .text
                        .get(cluster as usize..)
                        .and_then(|s| s.chars().next());
                    if let Some(c) = ch
                        && !crate::ja::is_jlreq_emphasis_exempt(c)
                        && cluster_adv > 0.0
                    {
                        let mark_x = gx + (cluster_adv - emph.advance_pt) * 0.5;
                        items.push(TaggedDrawItem {
                            tag: SemanticTag::Artifact,
                            item: DrawItem::TextRun {
                                x: mark_x,
                                baseline_y: by + emph.y_offset_pt,
                                font_id: emph.font_id,
                                font_size_pt: emph.font_size_pt,
                                color: emph_paint.clone(),
                                text: emph.text.clone(),
                                glyphs: emph.glyphs.clone(),
                                advance_pt: emph.advance_pt,
                                rotation_deg: 0.0,
                                href: None,
                                font_variations: Vec::new(),
                                lang: None,
                            },
                        });
                    }
                    gx += cluster_adv;
                }
            }
        }
        if ruby.width_pt > 0.0 {
            let stroke_w = run
                .decoration_thickness_pt
                .unwrap_or_else(|| (fs * 0.065).clamp(0.45, 1.2));
            let dec_color = run.decoration_color.as_ref().unwrap_or(&paint);
            if run.underline {
                let default_off = if run.underline_position.horizontal_is_under() {
                    (fs * 0.28).max(2.2)
                } else {
                    (fs * 0.14).max(1.2)
                };
                let y = by + run.underline_offset_pt.unwrap_or(default_off);
                push_text_decoration_stroke(
                    items,
                    x,
                    y,
                    x + ruby.width_pt,
                    y,
                    dec_color,
                    stroke_w,
                    run.decoration_style,
                );
            }
            if run.line_through {
                let y = by - fs * 0.30;
                push_text_decoration_stroke(
                    items,
                    x,
                    y,
                    x + ruby.width_pt,
                    y,
                    dec_color,
                    stroke_w,
                    run.decoration_style,
                );
            }
        }
        return;
    }
    if let Some(ref warichu) = run.inline_warichu {
        let fs = run.font_size_pt;
        let paint = run.effective_paint();
        if (run.inline_bg.is_some() || run.inline_border.is_some()) && warichu.width_pt > 0.0 {
            let radius = if run.inline_border.is_some() {
                2.0
            } else {
                0.0
            };
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: make_rect_item(
                    RectPt {
                        x: x - 1.2,
                        y: by - warichu.ascent_pt - 0.5,
                        w: warichu.width_pt + 2.4,
                        h: warichu.ascent_pt + warichu.descent_pt + 1.0,
                    },
                    radius,
                    run.inline_bg.clone(),
                    run.inline_border.clone().map(|c| (c, 0.5)),
                ),
            });
        }
        for wr in warichu.top_runs.iter().chain(warichu.bottom_runs.iter()) {
            items.push(TaggedDrawItem {
                tag: tag.clone(),
                item: DrawItem::TextRun {
                    x: x + wr.x_pt,
                    baseline_y: by + wr.y_offset_pt,
                    font_id: wr.font_id,
                    font_size_pt: wr.font_size_pt,
                    color: wr.color.clone(),
                    text: wr.text.clone(),
                    glyphs: wr.glyphs.clone(),
                    advance_pt: wr.advance_pt,
                    rotation_deg: 0.0,
                    href: run.href.clone(),
                    font_variations: run.font_variations.clone(),
                    lang: run.lang.clone(),
                },
            });
        }
        if warichu.width_pt > 0.0 {
            let stroke_w = run
                .decoration_thickness_pt
                .unwrap_or_else(|| (fs * 0.065).clamp(0.45, 1.2));
            let dec_color = run.decoration_color.as_ref().unwrap_or(&paint);
            if run.underline {
                let default_off = if run.underline_position.horizontal_is_under() {
                    (fs * 0.28).max(2.2)
                } else {
                    (fs * 0.14).max(1.2)
                };
                let y = by + run.underline_offset_pt.unwrap_or(default_off);
                push_text_decoration_stroke(
                    items,
                    x,
                    y,
                    x + warichu.width_pt,
                    y,
                    dec_color,
                    stroke_w,
                    run.decoration_style,
                );
            }
            if run.line_through {
                let y = by - fs * 0.30;
                push_text_decoration_stroke(
                    items,
                    x,
                    y,
                    x + warichu.width_pt,
                    y,
                    dec_color,
                    stroke_w,
                    run.decoration_style,
                );
            }
        }
        return;
    }
    if let Some(ref math) = run.inline_math {
        if (run.inline_bg.is_some() || run.inline_border.is_some()) && math.width_pt > 0.0 {
            let radius = if run.inline_border.is_some() {
                2.0
            } else {
                0.0
            };
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: make_rect_item(
                    RectPt {
                        x: x - 1.2,
                        y: by - math.ascent_pt - 1.0,
                        w: math.width_pt + 2.4,
                        h: math.ascent_pt + math.descent_pt + 2.0,
                    },
                    radius,
                    run.inline_bg.clone(),
                    run.inline_border.clone().map(|c| (c, 0.5)),
                ),
            });
        }
        emit_math_box(items, math, x, by, tag, run.href.as_deref());
        return;
    }
    let fs = run.font_size_pt;
    let paint = run.effective_paint();

    if (run.inline_bg.is_some() || run.inline_border.is_some()) && run.advance_pt > 0.0 {
        let radius = if run.inline_border.is_some() {
            2.0
        } else {
            0.0
        };
        items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: make_rect_item(
                RectPt {
                    x: x - 1.2,
                    y: by - fs * 0.88,
                    w: run.advance_pt + 2.4,
                    h: fs * 1.18,
                },
                radius,
                run.inline_bg.clone(),
                run.inline_border.clone().map(|c| (c, 0.5)),
            ),
        });
    }

    if paint.alpha() == 0 {
        return;
    }

    if let Some(ref raw_shadow) = run.text_shadow {
        let shadows = parse_text_shadows(raw_shadow, fs, &paint);
        for sh in shadows.iter().rev() {
            if sh.color.alpha() == 0 {
                continue;
            }
            if sh.blur <= 0.25 {
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::TextRun {
                        x: x + sh.offset_x,
                        baseline_y: by + sh.offset_y,
                        font_id: run.font_id,
                        font_size_pt: fs,
                        color: sh.color.clone(),
                        text: run.text.clone(),
                        glyphs: run.glyphs.clone(),
                        advance_pt: run.advance_pt,
                        rotation_deg: 0.0,
                        href: None,
                        font_variations: run.font_variations.clone(),
                        lang: None,
                    },
                });
            } else {
                let r = (sh.blur * 0.45).clamp(0.35, 12.0);
                let offsets = [
                    (-r, -r, 0.30_f32),
                    (r, -r, 0.30),
                    (-r, r, 0.30),
                    (r, r, 0.30),
                    (0.0, 0.0, 0.45),
                ];
                for (ox, oy, alpha_scale) in offsets {
                    let col = with_scaled_alpha(&sh.color, alpha_scale);
                    if col.alpha() == 0 {
                        continue;
                    }
                    items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::TextRun {
                            x: x + sh.offset_x + ox,
                            baseline_y: by + sh.offset_y + oy,
                            font_id: run.font_id,
                            font_size_pt: fs,
                            color: col,
                            text: run.text.clone(),
                            glyphs: run.glyphs.clone(),
                            advance_pt: run.advance_pt,
                            rotation_deg: 0.0,
                            href: None,
                            font_variations: run.font_variations.clone(),
                            lang: None,
                        },
                    });
                }
            }
        }
    }

    items.push(TaggedDrawItem {
        tag: tag.clone(),
        item: DrawItem::TextRun {
            x,
            baseline_y: by,
            font_id: run.font_id,
            font_size_pt: fs,
            color: paint.clone(),
            text: run.text.clone(),
            glyphs: run.glyphs.clone(),
            advance_pt: run.advance_pt,
            rotation_deg: 0.0,
            href: run.href.clone(),
            font_variations: run.font_variations.clone(),
            lang: run.lang.clone(),
        },
    });

    // JLREQ §3.3.9 / §3.5: emit horizontal emphasis marks (圏点・傍点) centered over/under
    // each non-exempt character cluster (skipping whitespace, control chars, and punctuation).
    if let Some(ref emph) = run.emphasis_mark {
        let emph_paint = emph.color.as_ref().unwrap_or(&paint);
        let mut gx = x;
        let mut idx = 0usize;
        while idx < run.glyphs.len() {
            let cluster = run.glyphs[idx].cluster;
            let mut cluster_adv = 0.0_f32;
            while idx < run.glyphs.len() && run.glyphs[idx].cluster == cluster {
                cluster_adv += run.glyphs[idx].x_advance_pt;
                idx += 1;
            }
            let ch = run
                .text
                .get(cluster as usize..)
                .and_then(|s| s.chars().next());
            if let Some(c) = ch
                && !crate::ja::is_jlreq_emphasis_exempt(c)
                && cluster_adv > 0.0
            {
                let mark_x = gx + (cluster_adv - emph.advance_pt) * 0.5;
                items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::TextRun {
                        x: mark_x,
                        baseline_y: by + emph.y_offset_pt,
                        font_id: emph.font_id,
                        font_size_pt: emph.font_size_pt,
                        color: emph_paint.clone(),
                        text: emph.text.clone(),
                        glyphs: emph.glyphs.clone(),
                        advance_pt: emph.advance_pt,
                        rotation_deg: 0.0,
                        href: None,
                        font_variations: Vec::new(),
                        lang: None,
                    },
                });
            }
            gx += cluster_adv;
        }
    }

    if run.advance_pt > 0.0 {
        let stroke_w = run
            .decoration_thickness_pt
            .unwrap_or_else(|| (fs * 0.065).clamp(0.45, 1.2));
        let dec_color = run.decoration_color.as_ref().unwrap_or(&paint);
        if run.underline {
            let default_off = if run.underline_position.horizontal_is_under() {
                (fs * 0.28).max(2.2)
            } else {
                (fs * 0.14).max(1.2)
            };
            let y = by + run.underline_offset_pt.unwrap_or(default_off);
            push_text_decoration_stroke(
                items,
                x,
                y,
                x + run.advance_pt,
                y,
                dec_color,
                stroke_w,
                run.decoration_style,
            );
        }
        if run.line_through {
            let y = by - fs * 0.30;
            push_text_decoration_stroke(
                items,
                x,
                y,
                x + run.advance_pt,
                y,
                dec_color,
                stroke_w,
                run.decoration_style,
            );
        }
    }
}
