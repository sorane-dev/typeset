// SPDX-License-Identifier: MIT OR Apache-2.0

//! Knuth-Plass optimal and balanced line-breaking for vertical (`vertical-rl`) paragraphs.

use crate::{
    font::FontBundle,
    ja::{is_inseparable_pair, is_jlreq_opening_bracket, is_kinsoku_no_end, is_kinsoku_no_start},
    style::{HangingPunctuation, LineBreak, TextWrap},
};

use super::{
    VAtom, VAtomKind, VerticalLayoutOptions, VerticalLinesWithLangs, VerticalShapedLine,
    VerticalSpacing, atom_pair_adjustment_pt, atomize::split_vertical_ruby_atom,
    line_finish::finish_vertical_line, pair_interior_shrink_pt, rebalance_vertical_widow_atoms,
};

pub(super) fn is_vertical_ascii_space(a: &VAtom) -> bool {
    a.is_single_char && a.first_char == ' ' && matches!(a.kind, VAtomKind::Rotated { .. })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_layout_vertical_optimal(
    atoms: &[VAtom],
    max_h: f32,
    indent: f32,
    first_start_bracket_trim: Option<bool>,
    spacing: VerticalSpacing,
    hanging: HangingPunctuation,
    line_height_mult: f32,
    opts: VerticalLayoutOptions,
    fonts: &FontBundle,
) -> Option<VerticalLinesWithLangs> {
    use crate::linebreak::{
        BreakItem, BreakParams, GlueTier, INF_PENALTY, pt_to_sp, solve_balanced, solve_knuth_plass,
    };

    let line_start_trim_of = |a: &VAtom, is_first_doc_line: bool| -> f32 {
        let should_trim = if is_first_doc_line {
            first_start_bracket_trim.unwrap_or_else(|| spacing.trim_line_start())
        } else {
            spacing.trim_line_start()
        };
        if should_trim
            && spacing.line_break != LineBreak::Anywhere
            && matches!(a.kind, VAtomKind::Upright { .. })
            && is_jlreq_opening_bracket(a.first_char)
        {
            (a.font_size_pt * 0.5).min((a.advance_pt - a.font_size_pt * 0.5).max(0.0))
        } else {
            0.0
        }
    };

    let mut out_lines: Vec<VerticalShapedLine> = Vec::new();
    let mut out_langs: Vec<Vec<Option<String>>> = Vec::new();
    let mut seg_start = 0usize;
    let mut global_line_idx = 0usize;

    for pos in 0..=atoms.len() {
        let is_break = pos == atoms.len() || matches!(atoms[pos].kind, VAtomKind::Break);
        if !is_break {
            continue;
        }
        let raw_para = &atoms[seg_start..pos];
        seg_start = pos + 1;

        if raw_para.is_empty() {
            if pos < atoms.len() {
                let is_first = global_line_idx == 0;
                let line_indent = if is_first { indent } else { 0.0 };
                let (line, r_langs) = finish_vertical_line(
                    &[],
                    spacing,
                    line_height_mult,
                    line_indent,
                    if is_first {
                        first_start_bracket_trim
                    } else {
                        None
                    },
                    None,
                    max_h,
                    fonts,
                );
                out_lines.push(line);
                out_langs.push(r_langs);
                global_line_idx += 1;
            }
            continue;
        }

        // Expand long multi-character group rubies so Knuth-Plass can split them cleanly
        // at grapheme boundaries with a soft penalty instead of overflowing.
        let mut expanded_atoms: Vec<VAtom> = Vec::with_capacity(raw_para.len());
        let mut is_ruby_split_boundary: Vec<bool> = Vec::with_capacity(raw_para.len());
        for a in raw_para {
            if a.advance_pt > max_h * 0.35
                && let Some(subs) = split_vertical_ruby_atom(a, fonts)
            {
                for (si, sub) in subs.into_iter().enumerate() {
                    expanded_atoms.push(sub);
                    is_ruby_split_boundary.push(si > 0);
                }
            } else {
                expanded_atoms.push(a.clone());
                is_ruby_split_boundary.push(false);
            }
        }
        let para_atoms: &[VAtom] = &expanded_atoms;

        let mut break_items: Vec<BreakItem> = Vec::new();
        let mut item_to_atom: Vec<Option<usize>> = Vec::new();
        let mut prev_atom_idx: Option<usize> = None;
        let mut prev_box_bi: Option<usize> = None;
        let mut pending_space = false;

        for (k, atom) in para_atoms.iter().enumerate() {
            if is_vertical_ascii_space(atom) {
                if prev_atom_idx.is_some() && !pending_space {
                    break_items.push(BreakItem::glue(
                        atom.advance_pt,
                        atom.advance_pt * 0.5,
                        atom.advance_pt * 0.33,
                        GlueTier::WordSpace,
                    ));
                    item_to_atom.push(Some(k));
                    pending_space = true;
                }
                continue;
            }

            if let Some(pk) = prev_atom_idx
                && !pending_space
            {
                if is_ruby_split_boundary[k] {
                    break_items.push(BreakItem::penalty(0.0, 250, false));
                    item_to_atom.push(None);
                } else {
                    let prev = &para_atoms[pk];
                    let pair_adj = atom_pair_adjustment_pt(spacing, prev, atom);
                    let forbidden = spacing.line_break != LineBreak::Anywhere
                        && (is_kinsoku_no_start(atom.first_char, spacing.line_break)
                            || matches!(atom.kind, VAtomKind::KanbunAnnotation { .. })
                            || is_kinsoku_no_end(prev.last_char)
                            || is_inseparable_pair(prev.last_char, atom.first_char));
                    let em = prev.font_size_pt.min(atom.font_size_pt).max(6.0);
                    if forbidden {
                        if pair_adj.abs() > 0.001
                            && let Some(bi) = prev_box_bi
                            && let BreakItem::Box { width_sp } = &mut break_items[bi]
                        {
                            *width_sp = (*width_sp + pt_to_sp(pair_adj)).max(0);
                        }
                        break_items.push(BreakItem::penalty(0.0, INF_PENALTY, false));
                        item_to_atom.push(None);
                    } else if pair_adj > 0.0 {
                        break_items.push(BreakItem::glue(
                            pair_adj,
                            pair_adj * 0.5,
                            pair_adj * 0.5,
                            GlueTier::Autospace,
                        ));
                        item_to_atom.push(None);
                    } else if pair_adj < 0.0 {
                        break_items.push(BreakItem::glue(
                            0.0,
                            em * 0.25,
                            (-pair_adj).min(em * 0.5),
                            GlueTier::Punctuation,
                        ));
                        item_to_atom.push(None);
                    } else {
                        let shrink = pair_interior_shrink_pt(spacing, prev, atom);
                        if shrink > 0.0 {
                            break_items.push(BreakItem::glue(
                                0.0,
                                em * 0.25,
                                shrink.min(em * 0.5),
                                GlueTier::Punctuation,
                            ));
                        } else {
                            break_items.push(BreakItem::glue(
                                0.0,
                                em * 0.15,
                                0.0,
                                GlueTier::Ideograph,
                            ));
                        }
                        item_to_atom.push(None);
                    }
                }
            }

            let mut eff_adv = atom.advance_pt;
            if prev_atom_idx.is_none() {
                let trim = line_start_trim_of(atom, global_line_idx == 0);
                eff_adv = (eff_adv - trim).max(0.0);
                if global_line_idx == 0
                    && crate::ja::is_hanging_punctuation_start(atom.first_char, hanging)
                {
                    eff_adv = 0.0;
                }
            }
            break_items.push(BreakItem::r#box(eff_adv));
            item_to_atom.push(Some(k));
            prev_atom_idx = Some(k);
            prev_box_bi = Some(break_items.len() - 1);
            pending_space = false;
        }

        while matches!(break_items.last(), Some(BreakItem::Glue { .. })) {
            break_items.pop();
            item_to_atom.pop();
        }
        if break_items.is_empty() {
            continue;
        }
        for bi in BreakItem::paragraph_end_items() {
            break_items.push(bi);
            item_to_atom.push(None);
        }

        let params = if opts.justify && spacing.text_wrap == TextWrap::Pretty {
            BreakParams::default()
        } else {
            BreakParams::ragged()
        };
        let first_h_sp = pt_to_sp((max_h - indent).max(24.0));
        let max_h_sp = pt_to_sp(max_h);
        let width_fn = |line_idx: usize| {
            if global_line_idx == 0 && line_idx == 0 {
                first_h_sp
            } else {
                max_h_sp
            }
        };

        let solved = match spacing.text_wrap {
            TextWrap::Balance => solve_balanced(&break_items, width_fn, &params)?,
            TextWrap::Pretty => solve_knuth_plass(&break_items, width_fn, &params)?,
            TextWrap::Wrap | TextWrap::NoWrap => return None,
        };

        let mut solved_atom_lines: Vec<Vec<VAtom>> = Vec::with_capacity(solved.len());
        for sl in &solved {
            let mut atom_lo: Option<usize> = None;
            let mut atom_hi: Option<usize> = None;
            for &mapped in &item_to_atom[sl.start..sl.end] {
                if let Some(aidx) = mapped {
                    atom_lo = Some(atom_lo.map_or(aidx, |cur| cur.min(aidx)));
                    atom_hi = Some(atom_hi.map_or(aidx, |cur| cur.max(aidx)));
                }
            }
            let Some((mut lo, mut hi)) = atom_lo.zip(atom_hi) else {
                continue;
            };
            while lo <= hi && is_vertical_ascii_space(&para_atoms[lo]) {
                lo += 1;
            }
            while hi >= lo && is_vertical_ascii_space(&para_atoms[hi]) {
                if hi == 0 {
                    break;
                }
                hi -= 1;
            }
            if lo <= hi {
                solved_atom_lines.push(para_atoms[lo..=hi].to_vec());
            }
        }
        if spacing.widow_chars >= 2 && solved_atom_lines.len() >= 2 {
            let n = solved_atom_lines.len();
            let (head, tail) = solved_atom_lines.split_at_mut(n - 1);
            rebalance_vertical_widow_atoms(&mut head[n - 2], &mut tail[0], max_h, spacing);
        }
        let last_solved_idx = solved_atom_lines.len().saturating_sub(1);
        for (li, slice) in solved_atom_lines.iter().enumerate() {
            let is_first_doc_line = global_line_idx == 0;
            let base_indent = if is_first_doc_line { indent } else { 0.0 };
            let line_indent = if is_first_doc_line
                && let Some(first) = slice.first()
                && crate::ja::is_hanging_punctuation_start(first.first_char, hanging)
            {
                let start_trim = line_start_trim_of(first, true);
                let hang_w = (first.advance_pt - start_trim).max(0.0);
                base_indent - hang_w
            } else {
                base_indent
            };
            let justify_target = (opts.justify && li < last_solved_idx).then_some(max_h);
            let (line, r_langs) = finish_vertical_line(
                slice,
                spacing,
                line_height_mult,
                line_indent,
                if is_first_doc_line {
                    first_start_bracket_trim
                } else {
                    None
                },
                justify_target,
                max_h,
                fonts,
            );
            out_lines.push(line);
            out_langs.push(r_langs);
            global_line_idx += 1;
        }
    }

    Some((out_lines, out_langs))
}
