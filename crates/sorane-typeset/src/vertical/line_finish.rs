// SPDX-License-Identifier: MIT OR Apache-2.0

//! Vertical line finalization: JLREQ optical yakumono kerning, justification, ruby overhang,
//! emphasis marks, kanbun marks, warichu columns, and vertical decorations.

use crate::{
    box_tree::BoxId,
    font::{FontBundle, FontId, ShapedGlyph},
    inline::PaintColor,
    ja::{
        JlreqCharClass, classify_jlreq, is_jlreq_opening_bracket, iter_ivs_clusters,
        jlreq_divided_punct_after_em, jlreq_interior_shrink_em, ruby_overhang_limit_ruby_em,
        vertical_yakumono_kerning_em,
    },
    style::{
        LineBreak, RubyAlign, RubyOverhang, RubyPosition, TextDecorationStyle,
        TextUnderlinePosition,
    },
};

use super::{
    KanbunMarkKind, VAtom, VAtomKind, VerticalPositionedRun, VerticalShapedLine, VerticalSpacing,
    atom_pair_adjustment_pt, combined_baseline,
};

fn adjacent_ruby_overhang_cap(
    adj: &VAtom,
    ch: char,
    shared_with_other_ruby: bool,
    ruby_fs: f32,
) -> f32 {
    if !matches!(adj.kind, VAtomKind::Upright { .. }) || adj.has_side_annotation || adj.has_ruby {
        return 0.0;
    }
    let mut cap = ruby_overhang_limit_ruby_em(ch) * ruby_fs;
    if shared_with_other_ruby {
        cap *= 0.5;
    }
    cap.min(adj.advance_pt * 0.5).max(0.0)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_vertical_line(
    atoms: &[VAtom],
    spacing: VerticalSpacing,
    line_height_mult: f32,
    first_line_indent_pt: f32,
    start_bracket_trim: Option<bool>,
    justify_target_h: Option<f32>,
    limit: f32,
    fonts: &FontBundle,
) -> (VerticalShapedLine, Vec<Option<String>>) {
    let mut runs: Vec<VerticalPositionedRun> = Vec::new();
    let mut run_langs: Vec<Option<String>> = Vec::new();
    let mut footnote_calls: Vec<(usize, BoxId)> = Vec::new();
    let mut cursor_y = first_line_indent_pt;
    let mut gaps: Vec<(usize, f32)> = Vec::new();
    let mut in_run_gaps: Vec<(usize, usize, f32)> = Vec::new();
    let mut interior_shrinks: Vec<(usize, usize, f32, bool)> = Vec::new();
    let mut last_upright_glyph: Option<(usize, usize, f32)> = None;
    let mut max_fs = 10.0_f32;
    let mut has_side = false;
    let mut has_ruby = false;
    // Track (run_index_of_parent_upright, glyph_index_within_parent) for emphasis marks so
    // vertical justification keeps 圏点 locked to their base glyphs.
    let mut emph_anchors: Vec<(usize, usize, usize)> = Vec::new();

    let mut i = 0usize;
    while i < atoms.len() {
        let atom = &atoms[i];
        let mut cross_run_shrink_cur = 0.0_f32;
        if i > 0 {
            let prev = &atoms[i - 1];
            let adj = atom_pair_adjustment_pt(spacing, prev, atom);
            if adj > 0. && spacing.line_break == LineBreak::Strict {
                gaps.push((runs.len(), adj));
            } else if adj == 0.0
                && !spacing.space_all()
                && spacing.line_break == LineBreak::Strict
                && matches!(prev.kind, VAtomKind::Upright { .. })
                && matches!(atom.kind, VAtomKind::Upright { .. })
            {
                let (sa, sb) = jlreq_interior_shrink_em(prev.last_char, atom.first_char);
                if sa > 0.0
                    && let Some((pri, pgi, pfs)) = last_upright_glyph
                {
                    interior_shrinks.push((pri, pgi, sa * pfs, false));
                }
                if sb > 0.0 {
                    cross_run_shrink_cur = sb * atom.font_size_pt;
                }
            }
            cursor_y += adj;
        }
        max_fs = max_fs.max(atom.font_size_pt);
        has_side |= atom.has_side_annotation;
        has_ruby |= atom.has_ruby;

        match &atom.kind {
            VAtomKind::Upright {
                text,
                font_id,
                font_size_pt,
                font_features,
                color,
                emphasis,
                href,
                footnote_call,
                underline,
                line_through,
                inline_bg,
                letter_spacing_pt,
            } => {
                // Coalesce consecutive upright atoms sharing style so `vert` GSUB runs smoothly.
                let mut combined = text.clone();
                let mut emph_marks: Vec<(usize, char)> = Vec::new();
                if let Some(fc) = *footnote_call
                    && !footnote_calls.contains(&fc)
                {
                    footnote_calls.push(fc);
                }
                if let Some(m) = *emphasis {
                    emph_marks.push((0, m));
                }
                let start_y = cursor_y;
                let mut local_atom_count = 1usize;
                let mut j = i + 1;
                while j < atoms.len() {
                    if let VAtomKind::Upright {
                        text: nt,
                        font_id: nfid,
                        font_size_pt: nfs,
                        font_features: nfeats,
                        color: nc,
                        emphasis: ne,
                        href: nhref,
                        footnote_call: nfc,
                        underline: nu,
                        line_through: nlt,
                        inline_bg: nbg,
                        letter_spacing_pt: nls,
                    } = &atoms[j].kind
                        && *nfid == *font_id
                        && (*nfs - *font_size_pt).abs() < 0.001
                        && nfeats == font_features
                        && *nc == *color
                        && *nhref == *href
                        && *nfc == *footnote_call
                        && *nu == *underline
                        && *nlt == *line_through
                        && *nbg == *inline_bg
                        && (*nls - *letter_spacing_pt).abs() < 0.001
                        && atoms[j].lang == atom.lang
                        && atoms[j].paint == atom.paint
                        && atoms[j].inline_bg_paint == atom.inline_bg_paint
                        && atoms[j].overprint == atom.overprint
                        && atoms[j].processing_step == atom.processing_step
                        && atoms[j].font_variations == atom.font_variations
                        && atoms[j].decoration == atom.decoration
                    {
                        if let Some(m) = *ne {
                            has_side = true;
                            emph_marks.push((local_atom_count, m));
                        }
                        combined.push_str(nt);
                        local_atom_count += 1;
                        j += 1;
                    } else {
                        break;
                    }
                }
                let mut shaped = fonts.shape_run_vertical_full_lang(
                    *font_id,
                    &combined,
                    *font_size_pt,
                    font_features,
                    &atom.font_variations,
                    atom.lang.as_deref(),
                );
                let mut eff_adv = shaped.advance_pt;
                if letter_spacing_pt.abs() > 0.001 {
                    for g in &mut shaped.glyphs {
                        let next_y = (g.y_advance_pt - *letter_spacing_pt).min(0.0);
                        eff_adv += g.y_advance_pt - next_y;
                        g.y_advance_pt = next_y;
                    }
                }
                let parent_run_idx = runs.len();
                if cross_run_shrink_cur > 0.0 && !shaped.glyphs.is_empty() {
                    interior_shrinks.push((parent_run_idx, 0, cross_run_shrink_cur, true));
                }
                // Apply JLREQ §3.1.5 line-start opening bracket half-width kerning (行頭始め括弧半角起こし),
                // §3.1.7 post-divided-punctuation spacing, and §3.1.4 consecutive-punctuation compression.
                let clusters = iter_ivs_clusters(&combined);
                let trim_line_start =
                    start_bracket_trim.unwrap_or_else(|| spacing.trim_line_start());
                if !spacing.space_all()
                    && clusters.len() == shaped.glyphs.len()
                    && !clusters.is_empty()
                {
                    let mut start_yakumono_idx = 0usize;
                    if i == 0 && trim_line_start && spacing.line_break != LineBreak::Anywhere {
                        let leading_open_count = clusters
                            .iter()
                            .take_while(|c| is_jlreq_opening_bracket(c.base))
                            .count();
                        for g in shaped.glyphs.iter_mut().take(leading_open_count) {
                            let cur_y = g.y_advance_pt;
                            let trim =
                                (*font_size_pt * 0.5).min((-cur_y - *font_size_pt * 0.5).max(0.0));
                            if trim > 0.0 {
                                g.y_offset_pt += trim;
                                g.y_advance_pt += trim;
                                eff_adv = (eff_adv - trim).max(0.0);
                            }
                        }
                        start_yakumono_idx = leading_open_count.saturating_sub(1);
                    }
                    if clusters.len() >= 2 {
                        let min_y_adv = -(*font_size_pt * 0.45);
                        for k in start_yakumono_idx..clusters.len() - 1 {
                            let div_em = jlreq_divided_punct_after_em(
                                clusters[k].base,
                                clusters[k + 1].base,
                            );
                            if div_em > 0.0 {
                                let extra = div_em * *font_size_pt;
                                shaped.glyphs[k].y_advance_pt -= extra;
                                eff_adv += extra;
                                if spacing.line_break == LineBreak::Strict {
                                    in_run_gaps.push((parent_run_idx, k, extra));
                                }
                                continue;
                            }
                            let adj_em = vertical_yakumono_kerning_em(
                                clusters[k].base,
                                clusters[k + 1].base,
                            );
                            if adj_em < 0.0 {
                                let cur_y = shaped.glyphs[k].y_advance_pt;
                                let target = (cur_y + (-adj_em) * *font_size_pt).min(min_y_adv);
                                let saved = (target - cur_y).max(0.0);
                                if saved > 0.0 {
                                    shaped.glyphs[k].y_advance_pt = target;
                                    eff_adv = (eff_adv - saved).max(0.0);
                                }
                            } else if spacing.line_break == LineBreak::Strict {
                                let (sa, sb) = jlreq_interior_shrink_em(
                                    clusters[k].base,
                                    clusters[k + 1].base,
                                );
                                if sa > 0.0 {
                                    interior_shrinks.push((
                                        parent_run_idx,
                                        k,
                                        sa * *font_size_pt,
                                        false,
                                    ));
                                }
                                if sb > 0.0 {
                                    interior_shrinks.push((
                                        parent_run_idx,
                                        k + 1,
                                        sb * *font_size_pt,
                                        true,
                                    ));
                                }
                            }
                        }
                    }
                }
                if !shaped.glyphs.is_empty() {
                    last_upright_glyph =
                        Some((parent_run_idx, shaped.glyphs.len() - 1, *font_size_pt));
                } else {
                    last_upright_glyph = None;
                }
                let mut glyph_offsets_y = Vec::with_capacity(shaped.glyphs.len());
                let mut gy = start_y;
                for g in &shaped.glyphs {
                    glyph_offsets_y.push(gy);
                    gy += (-g.y_advance_pt).max(0.0);
                }
                let cross_offset_pt = if footnote_call.is_some() {
                    *font_size_pt * 0.45
                } else {
                    0.0
                };
                let parent_run_idx = runs.len();
                runs.push(VerticalPositionedRun {
                    combined_em_pt: None,
                    font_id: *font_id,
                    font_size_pt: *font_size_pt,
                    color: *color,
                    paint: atom.paint.clone(),
                    text: combined,
                    glyphs: shaped.glyphs,
                    inline_offset_pt: start_y,
                    cross_offset_pt,
                    advance_pt: eff_adv,
                    rotation_deg: 0.0,
                    href: href.clone(),
                    underline: *underline,
                    line_through: *line_through,
                    decoration_style: atom.decoration.decoration_style,
                    decoration_color: atom.decoration.decoration_color.clone(),
                    underline_position: atom.decoration.underline_position,
                    underline_offset_pt: atom.decoration.underline_offset_pt,
                    decoration_thickness_pt: atom.decoration.decoration_thickness_pt,
                    inline_bg: *inline_bg,
                    inline_bg_paint: atom.inline_bg_paint.clone(),
                    overprint: atom.overprint,
                    processing_step: atom.processing_step.clone(),
                    font_variations: atom.font_variations.clone(),
                });
                run_langs.push(atom.lang.clone());

                // Emit emphasis marks (圏点) on the right or left side of each emphasized character
                // per `text-emphasis-position` and `text-emphasis-color` (JLREQ §3.3.9).
                if !emph_marks.is_empty() {
                    let em_fs = (*font_size_pt * 0.5).max(5.0);
                    let mark_cross_abs = *font_size_pt * 0.5 + em_fs * 0.5 + 0.5;
                    let mark_cross = if atom.decoration.emphasis_position.vertical_is_left() {
                        -mark_cross_abs
                    } else {
                        mark_cross_abs
                    };
                    let emph_paint = atom
                        .decoration
                        .emphasis_color
                        .clone()
                        .or_else(|| atom.paint.clone());
                    let emph_color = atom
                        .decoration
                        .emphasis_color
                        .as_ref()
                        .map(PaintColor::to_rgba_fallback)
                        .unwrap_or(*color);
                    for (glyph_idx, m_ch) in emph_marks {
                        let my = glyph_offsets_y
                            .get(glyph_idx)
                            .copied()
                            .unwrap_or(start_y + glyph_idx as f32 * *font_size_pt);
                        let resolved = resolve_emphasis_glyph(m_ch, fonts);
                        let m_fid = fonts
                            .select_font_for_char(resolved, false, false)
                            .unwrap_or(FontId(0));
                        let mut m_buf = [0u8; 4];
                        let m_str = resolved.encode_utf8(&mut m_buf);
                        let m_shaped = fonts.shape_run_vertical(m_fid, m_str, em_fs);
                        emph_anchors.push((runs.len(), parent_run_idx, glyph_idx));
                        runs.push(VerticalPositionedRun {
                            combined_em_pt: None,
                            font_id: m_fid,
                            font_size_pt: em_fs,
                            color: emph_color,
                            paint: emph_paint.clone(),
                            text: m_str.to_owned(),
                            glyphs: m_shaped.glyphs,
                            inline_offset_pt: my + (*font_size_pt - em_fs) * 0.5,
                            cross_offset_pt: mark_cross,
                            advance_pt: m_shaped.advance_pt,
                            rotation_deg: 0.0,
                            href: None,
                            underline: false,
                            line_through: false,
                            decoration_style: TextDecorationStyle::Solid,
                            decoration_color: None,
                            underline_position: TextUnderlinePosition::Auto,
                            underline_offset_pt: None,
                            decoration_thickness_pt: None,
                            inline_bg: None,
                            inline_bg_paint: None,
                            overprint: atom.overprint,
                            processing_step: atom.processing_step.clone(),
                            font_variations: atom.font_variations.clone(),
                        });
                        run_langs.push(atom.lang.clone());
                    }
                }

                cursor_y = start_y + eff_adv;
                i = j;
                continue;
            }
            VAtomKind::Rotated {
                text,
                font_id,
                font_size_pt,
                color,
                glyphs,
                href,
                footnote_call,
                underline,
                line_through,
                inline_bg,
            } => {
                if let Some(fc) = *footnote_call
                    && !footnote_calls.contains(&fc)
                {
                    footnote_calls.push(fc);
                }
                runs.push(VerticalPositionedRun {
                    combined_em_pt: None,
                    font_id: *font_id,
                    font_size_pt: *font_size_pt,
                    color: *color,
                    paint: atom.paint.clone(),
                    text: text.clone(),
                    glyphs: glyphs.clone(),
                    inline_offset_pt: cursor_y,
                    cross_offset_pt: -(*font_size_pt
                        * fonts.face_central_baseline_offset_em(*font_id))
                        + (atom.font_size_pt * fonts.face_baseline_shift_em(*font_id)),
                    advance_pt: atom.advance_pt,
                    rotation_deg: 90.0,
                    href: href.clone(),
                    underline: *underline,
                    line_through: *line_through,
                    decoration_style: atom.decoration.decoration_style,
                    decoration_color: atom.decoration.decoration_color.clone(),
                    underline_position: atom.decoration.underline_position,
                    underline_offset_pt: atom.decoration.underline_offset_pt,
                    decoration_thickness_pt: atom.decoration.decoration_thickness_pt,
                    inline_bg: *inline_bg,
                    inline_bg_paint: atom.inline_bg_paint.clone(),
                    overprint: atom.overprint,
                    processing_step: atom.processing_step.clone(),
                    font_variations: atom.font_variations.clone(),
                });
                run_langs.push(atom.lang.clone());
                cursor_y += atom.advance_pt;
            }
            VAtomKind::TateChuYoko {
                text,
                font_id,
                eff_font_size_pt,
                underline,
                line_through,
                inline_bg,
                base_font_size_pt,
                color,
                glyphs,
                horiz_advance_pt,
                emphasis,
                href,
                footnote_call,
                shoulder_offset_pt,
            } => {
                if let Some(fc) = *footnote_call
                    && !footnote_calls.contains(&fc)
                {
                    footnote_calls.push(fc);
                }
                runs.push(VerticalPositionedRun {
                    combined_em_pt: Some(*base_font_size_pt),
                    font_id: *font_id,
                    font_size_pt: *eff_font_size_pt,
                    color: *color,
                    paint: atom.paint.clone(),
                    text: text.clone(),
                    glyphs: glyphs.clone(),
                    inline_offset_pt: cursor_y
                        + combined_baseline(*base_font_size_pt, *eff_font_size_pt),
                    cross_offset_pt: *shoulder_offset_pt - (horiz_advance_pt * 0.5),
                    advance_pt: *horiz_advance_pt,
                    rotation_deg: 0.0,
                    href: href.clone(),
                    underline: *underline,
                    line_through: *line_through,
                    decoration_style: atom.decoration.decoration_style,
                    decoration_color: atom.decoration.decoration_color.clone(),
                    underline_position: atom.decoration.underline_position,
                    underline_offset_pt: atom.decoration.underline_offset_pt,
                    decoration_thickness_pt: atom.decoration.decoration_thickness_pt,
                    inline_bg: *inline_bg,
                    inline_bg_paint: atom.inline_bg_paint.clone(),
                    overprint: atom.overprint,
                    processing_step: atom.processing_step.clone(),
                    font_variations: atom.font_variations.clone(),
                });
                run_langs.push(atom.lang.clone());
                if let Some(m_ch) = *emphasis {
                    let em_fs = (*base_font_size_pt * 0.5).max(5.0);
                    let mark_cross_abs = *base_font_size_pt * 0.5 + em_fs * 0.5 + 0.5;
                    let mark_cross = if atom.decoration.emphasis_position.vertical_is_left() {
                        -mark_cross_abs
                    } else {
                        mark_cross_abs
                    };
                    let emph_paint = atom
                        .decoration
                        .emphasis_color
                        .clone()
                        .or_else(|| atom.paint.clone());
                    let emph_color = atom
                        .decoration
                        .emphasis_color
                        .as_ref()
                        .map(PaintColor::to_rgba_fallback)
                        .unwrap_or(*color);
                    let resolved = resolve_emphasis_glyph(m_ch, fonts);
                    let m_fid = fonts
                        .select_font_for_char(resolved, false, false)
                        .unwrap_or(FontId(0));
                    let mut m_buf = [0u8; 4];
                    let m_str = resolved.encode_utf8(&mut m_buf);
                    let m_shaped = fonts.shape_run_vertical(m_fid, m_str, em_fs);
                    runs.push(VerticalPositionedRun {
                        combined_em_pt: None,
                        font_id: m_fid,
                        font_size_pt: em_fs,
                        color: emph_color,
                        paint: emph_paint,
                        text: m_str.to_owned(),
                        glyphs: m_shaped.glyphs,
                        inline_offset_pt: cursor_y + (*base_font_size_pt - em_fs) * 0.5,
                        cross_offset_pt: mark_cross,
                        advance_pt: m_shaped.advance_pt,
                        rotation_deg: 0.0,
                        href: None,
                        underline: false,
                        line_through: false,
                        decoration_style: TextDecorationStyle::Solid,
                        decoration_color: None,
                        underline_position: TextUnderlinePosition::Auto,
                        underline_offset_pt: None,
                        decoration_thickness_pt: None,
                        inline_bg: None,
                        inline_bg_paint: None,
                        overprint: atom.overprint,
                        processing_step: atom.processing_step.clone(),
                        font_variations: atom.font_variations.clone(),
                    });
                    run_langs.push(atom.lang.clone());
                }
                cursor_y += atom.advance_pt;
            }
            VAtomKind::Ruby {
                base_font_size_pt,
                color,
                ruby_position,
                ruby_align,
                href,
                base_runs,
                ruby_runs,
                base_h,
                ruby_h,
                secondary_ruby_position,
                secondary_ruby_runs,
                secondary_ruby_h,
                ..
            } => {
                let ruby_fs = (*base_font_size_pt * 0.5).max(5.5);
                let max_ruby_h = ruby_h.max(*secondary_ruby_h);
                // JLREQ §3.3.3 & §3.3.4: allow ruby longer than its base to overhang onto eligible
                // adjacent characters (up to 1 ruby-em on kana, 0.5 ruby-em on kanji, 0 on punctuation/edges),
                // and flush-align base + ruby at line start (肩付き) and line end (足付き).
                let is_line_start = i == 0;
                let is_line_end = i + 1 == atoms.len();
                let (over_before, over_after, eff_slot_h) = if max_ruby_h > *base_h
                    && atom.decoration.ruby_overhang != RubyOverhang::None
                {
                    let excess = max_ruby_h - *base_h;
                    let over_b = if i > 0 {
                        let shared_prev =
                            i >= 2 && matches!(atoms[i - 2].kind, VAtomKind::Ruby { .. });
                        let want = if is_line_end && !is_line_start {
                            excess
                        } else {
                            excess * 0.5
                        };
                        want.min(adjacent_ruby_overhang_cap(
                            &atoms[i - 1],
                            atoms[i - 1].last_char,
                            shared_prev,
                            ruby_fs,
                        ))
                    } else {
                        0.0
                    };
                    let over_a = if i + 1 < atoms.len() {
                        let shared_next = i + 2 < atoms.len()
                            && matches!(atoms[i + 2].kind, VAtomKind::Ruby { .. });
                        let want = if is_line_start && !is_line_end {
                            excess
                        } else {
                            excess * 0.5
                        };
                        want.min(adjacent_ruby_overhang_cap(
                            &atoms[i + 1],
                            atoms[i + 1].first_char,
                            shared_next,
                            ruby_fs,
                        ))
                    } else {
                        0.0
                    };
                    let eff_h = (max_ruby_h - over_b - over_a).max(*base_h);
                    (over_b, over_a, eff_h)
                } else {
                    (0.0, 0.0, atom.advance_pt)
                };

                let n_base: usize = base_runs.iter().map(|(_, _, g, _)| g.len()).sum();
                let (base_start_off, base_gap_extra) = if is_line_start && !is_line_end {
                    (0.0, 0.0)
                } else if is_line_end && !is_line_start {
                    ((eff_slot_h - *base_h).max(0.0), 0.0)
                } else if *base_h < eff_slot_h && n_base >= 2 {
                    let u = (eff_slot_h - *base_h) / (2.0 * n_base as f32);
                    (u, 2.0 * u)
                } else {
                    (((eff_slot_h - *base_h) * 0.5).max(0.0), 0.0)
                };
                let mut by = cursor_y + base_start_off;
                let mut base_seen = 0usize;
                let mut base_glyph_ys: Vec<f32> = Vec::with_capacity(n_base);
                for (fid, txt, glyphs, adv) in base_runs {
                    let mut g_vec = glyphs.clone();
                    let mut run_adv = *adv;
                    let mut gy = by;
                    for g in &mut g_vec {
                        base_glyph_ys.push(gy);
                        if base_gap_extra > 0.0 && base_seen + 1 < n_base {
                            g.y_advance_pt -= base_gap_extra;
                            run_adv += base_gap_extra;
                        }
                        gy += -g.y_advance_pt;
                        base_seen += 1;
                    }
                    runs.push(VerticalPositionedRun {
                        combined_em_pt: None,
                        font_id: *fid,
                        font_size_pt: *base_font_size_pt,
                        color: *color,
                        paint: atom.paint.clone(),
                        text: txt.clone(),
                        glyphs: g_vec,
                        inline_offset_pt: by,
                        cross_offset_pt: 0.0,
                        advance_pt: run_adv,
                        rotation_deg: 0.0,
                        href: href.clone(),
                        underline: false,
                        line_through: false,
                        decoration_style: TextDecorationStyle::Solid,
                        decoration_color: None,
                        underline_position: TextUnderlinePosition::Auto,
                        underline_offset_pt: None,
                        decoration_thickness_pt: None,
                        inline_bg: None,
                        inline_bg_paint: None,
                        overprint: atom.overprint,
                        processing_step: atom.processing_step.clone(),
                        font_variations: atom.font_variations.clone(),
                    });
                    run_langs.push(atom.lang.clone());
                    by += run_adv;
                }

                // JLREQ §3.3.9: place emphasis marks on the opposite side of ruby annotations so
                // they never collide on the same side of the base text.
                if let Some(m_ch) = atom.decoration.ruby_emphasis_mark
                    && secondary_ruby_runs.is_empty()
                {
                    let em_fs = (*base_font_size_pt * 0.5).max(5.0);
                    let mark_cross_abs = *base_font_size_pt * 0.5 + em_fs * 0.5 + 0.5;
                    let mark_cross = if *ruby_position == RubyPosition::Over {
                        -mark_cross_abs
                    } else {
                        mark_cross_abs
                    };
                    let emph_paint = atom
                        .decoration
                        .emphasis_color
                        .clone()
                        .or_else(|| atom.paint.clone());
                    let emph_color = atom
                        .decoration
                        .emphasis_color
                        .as_ref()
                        .map(PaintColor::to_rgba_fallback)
                        .unwrap_or(*color);
                    let resolved = resolve_emphasis_glyph(m_ch, fonts);
                    let m_fid = fonts
                        .select_font_for_char(resolved, false, false)
                        .unwrap_or(FontId(0));
                    let mut m_buf = [0u8; 4];
                    let m_str = resolved.encode_utf8(&mut m_buf);
                    let m_shaped = fonts.shape_run_vertical(m_fid, m_str, em_fs);
                    for gy in base_glyph_ys {
                        runs.push(VerticalPositionedRun {
                            combined_em_pt: None,
                            font_id: m_fid,
                            font_size_pt: em_fs,
                            color: emph_color,
                            paint: emph_paint.clone(),
                            text: m_str.to_owned(),
                            glyphs: m_shaped.glyphs.clone(),
                            inline_offset_pt: gy + (*base_font_size_pt - em_fs) * 0.5,
                            cross_offset_pt: mark_cross,
                            advance_pt: m_shaped.advance_pt,
                            rotation_deg: 0.0,
                            href: None,
                            underline: false,
                            line_through: false,
                            decoration_style: TextDecorationStyle::Solid,
                            decoration_color: None,
                            underline_position: TextUnderlinePosition::Auto,
                            underline_offset_pt: None,
                            decoration_thickness_pt: None,
                            inline_bg: None,
                            inline_bg_paint: None,
                            overprint: atom.overprint,
                            processing_step: atom.processing_step.clone(),
                            font_variations: atom.font_variations.clone(),
                        });
                        run_langs.push(atom.lang.clone());
                    }
                }

                let ruby_box_h = eff_slot_h + over_before + over_after;
                let emit_ruby_tier = |tier_runs: &[(FontId, String, Vec<ShapedGlyph>, f32)],
                                      tier_h: f32,
                                      tier_pos: RubyPosition,
                                      out_runs: &mut Vec<VerticalPositionedRun>,
                                      out_langs: &mut Vec<Option<String>>,
                                      lang: &Option<String>| {
                    let cross = match tier_pos {
                        RubyPosition::Over => *base_font_size_pt * 0.5 + ruby_fs * 0.5 + 1.2,
                        RubyPosition::Under => -(*base_font_size_pt * 0.5 + ruby_fs * 0.5 + 1.2),
                    };
                    let n_ruby: usize = tier_runs.iter().map(|(_, _, g, _)| g.len()).sum();
                    let (ruby_start_off, ruby_gap_extra) = if tier_h < ruby_box_h && n_ruby >= 2 {
                        match ruby_align {
                            RubyAlign::Start => (0.0, 0.0),
                            RubyAlign::Center => (((ruby_box_h - tier_h) * 0.5).max(0.0), 0.0),
                            RubyAlign::SpaceAround => {
                                let u = (ruby_box_h - tier_h) / (2.0 * n_ruby as f32);
                                (u, 2.0 * u)
                            }
                            RubyAlign::SpaceBetween => {
                                let g_extra = (ruby_box_h - tier_h) / (n_ruby - 1) as f32;
                                (0.0, g_extra)
                            }
                        }
                    } else {
                        match ruby_align {
                            RubyAlign::Start => (0.0, 0.0),
                            RubyAlign::Center
                            | RubyAlign::SpaceAround
                            | RubyAlign::SpaceBetween => {
                                (((ruby_box_h - tier_h) * 0.5).max(0.0), 0.0)
                            }
                        }
                    };
                    let mut ry = cursor_y - over_before + ruby_start_off;
                    let mut ruby_seen = 0usize;
                    for (fid, txt, glyphs, adv) in tier_runs {
                        let mut g_vec = glyphs.clone();
                        let mut run_adv = *adv;
                        if ruby_gap_extra > 0.0 {
                            for g in &mut g_vec {
                                if ruby_seen + 1 < n_ruby {
                                    g.y_advance_pt -= ruby_gap_extra;
                                    run_adv += ruby_gap_extra;
                                }
                                ruby_seen += 1;
                            }
                        }
                        out_runs.push(VerticalPositionedRun {
                            combined_em_pt: None,
                            font_id: *fid,
                            font_size_pt: ruby_fs,
                            color: *color,
                            paint: atom.paint.clone(),
                            text: txt.clone(),
                            glyphs: g_vec,
                            inline_offset_pt: ry,
                            cross_offset_pt: cross,
                            advance_pt: run_adv,
                            rotation_deg: 0.0,
                            href: href.clone(),
                            underline: false,
                            line_through: false,
                            decoration_style: TextDecorationStyle::Solid,
                            decoration_color: None,
                            underline_position: TextUnderlinePosition::Auto,
                            underline_offset_pt: None,
                            decoration_thickness_pt: None,
                            inline_bg: None,
                            inline_bg_paint: None,
                            overprint: atom.overprint,
                            processing_step: atom.processing_step.clone(),
                            font_variations: atom.font_variations.clone(),
                        });
                        out_langs.push(lang.clone());
                        ry += run_adv;
                    }
                };
                emit_ruby_tier(
                    ruby_runs,
                    *ruby_h,
                    *ruby_position,
                    &mut runs,
                    &mut run_langs,
                    &atom.lang,
                );
                if let Some(sec_pos) = *secondary_ruby_position
                    && !secondary_ruby_runs.is_empty()
                {
                    emit_ruby_tier(
                        secondary_ruby_runs,
                        *secondary_ruby_h,
                        sec_pos,
                        &mut runs,
                        &mut run_langs,
                        &atom.lang,
                    );
                }
                cursor_y += eff_slot_h;
            }
            VAtomKind::Warichu {
                columns,
                color,
                href,
                ..
            } => {
                for (side, column) in columns.iter().enumerate() {
                    let mut y = cursor_y;
                    for (fid, text, glyphs, adv) in column {
                        runs.push(VerticalPositionedRun {
                            combined_em_pt: None,
                            font_id: *fid,
                            font_size_pt: atom.font_size_pt * 0.5,
                            color: *color,
                            paint: atom.paint.clone(),
                            text: text.clone(),
                            glyphs: glyphs.clone(),
                            inline_offset_pt: y,
                            cross_offset_pt: atom.font_size_pt
                                * if side == 0 { 0.27 } else { -0.27 },
                            advance_pt: *adv,
                            rotation_deg: 0.,
                            href: href.clone(),
                            underline: false,
                            line_through: false,
                            decoration_style: TextDecorationStyle::Solid,
                            decoration_color: None,
                            underline_position: TextUnderlinePosition::Auto,
                            underline_offset_pt: None,
                            decoration_thickness_pt: None,
                            inline_bg: None,
                            inline_bg_paint: None,
                            overprint: atom.overprint,
                            processing_step: atom.processing_step.clone(),
                            font_variations: atom.font_variations.clone(),
                        });
                        run_langs.push(atom.lang.clone());
                        y += adv;
                    }
                }
                cursor_y += atom.advance_pt;
            }
            VAtomKind::KanbunAnnotation {
                kind,
                base_font_size_pt,
                mark_font_size_pt,
                color,
                runs: k_runs,
                total_h,
            } => {
                let (cross, mut y) = match kind {
                    KanbunMarkKind::Kaeriten => (
                        -(*base_font_size_pt * 0.5 + *mark_font_size_pt * 0.35),
                        (cursor_y - *total_h * 0.85).max(0.0),
                    ),
                    KanbunMarkKind::Okurigana => (
                        *base_font_size_pt * 0.5 + *mark_font_size_pt * 0.35,
                        (cursor_y - *mark_font_size_pt * 0.85).max(0.0),
                    ),
                    KanbunMarkKind::Tateten => (0.0, cursor_y),
                };
                for (fid, text, glyphs, adv) in k_runs {
                    runs.push(VerticalPositionedRun {
                        combined_em_pt: None,
                        font_id: *fid,
                        font_size_pt: *mark_font_size_pt,
                        color: *color,
                        paint: atom.paint.clone(),
                        text: text.clone(),
                        glyphs: glyphs.clone(),
                        inline_offset_pt: y,
                        cross_offset_pt: cross,
                        advance_pt: *adv,
                        rotation_deg: 0.0,
                        href: None,
                        underline: false,
                        line_through: false,
                        decoration_style: TextDecorationStyle::Solid,
                        decoration_color: None,
                        underline_position: TextUnderlinePosition::Auto,
                        underline_offset_pt: None,
                        decoration_thickness_pt: None,
                        inline_bg: None,
                        inline_bg_paint: None,
                        overprint: atom.overprint,
                        processing_step: atom.processing_step.clone(),
                        font_variations: atom.font_variations.clone(),
                    });
                    run_langs.push(atom.lang.clone());
                    y += adv;
                }
                cursor_y += atom.advance_pt;
            }
            VAtomKind::Break => {}
        }
        i += 1;
    }

    let is_main_upright = |r: &VerticalPositionedRun| {
        r.rotation_deg.abs() < 0.01 && r.cross_offset_pt.abs() < 0.01 && !r.glyphs.is_empty()
    };

    if cursor_y > limit {
        let mut needed = cursor_y - limit;
        let mut run_shrink_deltas = vec![0.0_f32; runs.len()];

        // Step 1 (JLREQ §3.8.2): remove trailing half-em blank on a line-ending closing mark/comma/period.
        if !spacing.space_all()
            && spacing.line_break == LineBreak::Strict
            && let Some(ri) = runs.iter().rposition(&is_main_upright)
            && let Some(last_ch) = iter_ivs_clusters(&runs[ri].text).last().map(|c| c.base)
            && matches!(
                classify_jlreq(last_ch),
                JlreqCharClass::CommaPeriod | JlreqCharClass::ClosingBracket
            )
        {
            let r = &mut runs[ri];
            let fs = r.font_size_pt;
            if let Some(g) = r.glyphs.last_mut() {
                let trim = needed
                    .min(fs * 0.5)
                    .min((-g.y_advance_pt - fs * 0.5).max(0.0));
                if trim > 0.0 {
                    g.y_advance_pt += trim;
                    r.advance_pt -= trim;
                    run_shrink_deltas[ri] += trim;
                    needed = (needed - trim).max(0.0);
                    cursor_y -= trim;
                }
            }
        }

        // Step 2 (JLREQ §3.8.2–§3.8.3): compress interior built-in punctuation blanks proportionally
        // without collapsing any glyph below 0.5em.
        if needed > 0.0 && !interior_shrinks.is_empty() {
            let avail: Vec<(usize, usize, f32, bool)> = interior_shrinks
                .into_iter()
                .filter_map(|(ri, gi, cap, shift_ink)| {
                    let r = runs.get(ri)?;
                    let g = r.glyphs.get(gi)?;
                    let room = (-g.y_advance_pt - r.font_size_pt * 0.5).max(0.0);
                    let usable = cap.min(room);
                    (usable > 0.01).then_some((ri, gi, usable, shift_ink))
                })
                .collect();
            let total_avail: f32 = avail.iter().map(|x| x.2).sum();
            if total_avail > 0.0 {
                let ratio = (needed / total_avail).min(1.0);
                for (ri, gi, usable, shift_ink) in avail {
                    let r = &mut runs[ri];
                    let g = &mut r.glyphs[gi];
                    let room = (-g.y_advance_pt - r.font_size_pt * 0.5).max(0.0);
                    let trim = (usable * ratio).min(room);
                    if trim > 0.0 {
                        if shift_ink {
                            g.y_offset_pt += trim;
                        }
                        g.y_advance_pt += trim;
                        r.advance_pt -= trim;
                        run_shrink_deltas[ri] += trim;
                        needed = (needed - trim).max(0.0);
                        cursor_y -= trim;
                    }
                }
            }
        }

        // Apply run-level inline_offset shifts caused by Step 1 / Step 2 in-run shrinks.
        if run_shrink_deltas.iter().any(|&d| d > 0.0) {
            let mut cum = 0.0_f32;
            for (ri, run) in runs.iter_mut().enumerate() {
                if !emph_anchors.iter().any(|&(ei, _, _)| ei == ri) {
                    run.inline_offset_pt -= cum;
                }
                cum += run_shrink_deltas[ri];
            }
        }

        // Step 3 (JLREQ §3.8.3): recover positive elastic gaps (autospace & divided punctuation).
        if needed > 0.0 {
            let total_inter: f32 = gaps.iter().map(|(_, gap)| *gap).sum();
            let total_in_run: f32 = in_run_gaps.iter().map(|(_, _, gap)| *gap).sum();
            let total = total_inter + total_in_run;
            if total > 0.0 {
                let ratio = (needed / total).min(1.0);
                let mut in_run_deltas = vec![0.0_f32; runs.len()];
                for (ri, gi, gap) in in_run_gaps {
                    let trim = gap * ratio;
                    if let Some(r) = runs.get_mut(ri)
                        && let Some(g) = r.glyphs.get_mut(gi)
                    {
                        g.y_advance_pt += trim;
                        r.advance_pt -= trim;
                        in_run_deltas[ri] += trim;
                        cursor_y -= trim;
                    }
                }
                let mut shift = 0.0_f32;
                let mut gaps_iter = gaps.into_iter().peekable();
                for (ri, run) in runs.iter_mut().enumerate() {
                    while let Some((_, gap)) = gaps_iter.next_if(|(index, _)| *index == ri) {
                        let trim = gap * ratio;
                        shift += trim;
                        cursor_y -= trim;
                    }
                    if !emph_anchors.iter().any(|&(ei, _, _)| ei == ri) {
                        run.inline_offset_pt -= shift;
                    }
                    shift += in_run_deltas[ri];
                }
            }
        }
    }

    // Vertical justification (`text-align: justify` or JLREQ §4.1.7 `-sorane-jidori`): distribute
    // column slack per JLREQ §3.8.4 priority tiers (Priority 1 punctuation/autospace up to 0.25em
    // first, then Priority 2 ideograph/kana gaps) while keeping side emphasis marks (圏点) anchored.
    let eff_justify_target = justify_target_h.or(spacing.jidori_target_pt);
    let is_jidori = justify_target_h.is_none() && spacing.jidori_target_pt.is_some();
    if let Some(target_h) = eff_justify_target {
        let slack = target_h - cursor_y;
        let max_slack = if is_jidori {
            target_h * 0.95
        } else {
            target_h * 0.35
        };
        if slack > 0.5 && slack < max_slack {
            let tiers = crate::ja::justification_gap_tiers(
                runs.iter()
                    .filter(|r| is_main_upright(r))
                    .map(|r| (r.text.as_str(), r.glyphs.as_slice())),
            );
            let tier1_cap = if is_jidori {
                f32::INFINITY
            } else {
                max_fs * 0.25
            };
            let (deltas, _) = crate::ja::distribute_jlreq_justification(&tiers, slack, tier1_cap);
            if deltas.iter().any(|&d| d > 0.0) {
                let mut seen_glyphs = 0usize;
                let mut cum_shift = 0.0_f32;
                for (ri, run) in runs.iter_mut().enumerate() {
                    if emph_anchors.iter().any(|&(ei, _, _)| ei == ri) {
                        continue;
                    }
                    run.inline_offset_pt += cum_shift;
                    if is_main_upright(run) {
                        for g in &mut run.glyphs {
                            let add = deltas.get(seen_glyphs).copied().unwrap_or(0.0);
                            if add > 0.0 {
                                g.y_advance_pt -= add;
                                run.advance_pt += add;
                                cum_shift += add;
                            }
                            seen_glyphs += 1;
                        }
                    }
                }
                cursor_y += cum_shift;
            }
        }
    }

    // Re-sync side emphasis marks (圏点) to their parent base glyphs after any shrinking/justification.
    for &(emph_idx, parent_idx, glyph_idx) in &emph_anchors {
        let target_y = {
            let parent = &runs[parent_idx];
            let mut y = parent.inline_offset_pt;
            for g in parent.glyphs.iter().take(glyph_idx) {
                y += (-g.y_advance_pt).max(0.0);
            }
            y
        };
        runs[emph_idx].inline_offset_pt = target_y;
    }

    let has_double_ruby = atoms.iter().any(|a| {
        matches!(
            a.kind,
            VAtomKind::Ruby {
                secondary_ruby_position: Some(_),
                ..
            }
        )
    });
    let extra_side = if has_side { max_fs * 0.6 + 2.0 } else { 0.0 };
    let extra_double = if has_double_ruby {
        max_fs * 0.6 + 2.0
    } else {
        0.0
    };
    let line_pitch_pt = (max_fs * line_height_mult).max(max_fs + extra_side + extra_double + 2.0)
        + extra_side * 0.5
        + extra_double * 0.5;

    debug_assert_eq!(runs.len(), run_langs.len());
    (
        VerticalShapedLine {
            runs,
            inline_size_pt: cursor_y,
            line_pitch_pt,
            has_ruby,
            footnote_calls,
        },
        run_langs,
    )
}

fn resolve_emphasis_glyph(ch: char, fonts: &FontBundle) -> char {
    crate::ja::resolve_emphasis_glyph(ch, fonts)
}
