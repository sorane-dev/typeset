// SPDX-License-Identifier: MIT OR Apache-2.0

//! Horizontal line accumulator ([`PendingLine`]), JLREQ yakumono/autospace adjustment,
//! optical justification, ruby overhang, and line alignment.

use crate::{
    box_tree::BoxId,
    font::{FontBundle, FontId, OpenTypeFeature, ShapedGlyph},
    style::{FontOpticalSizing, TextAlign, TextAlignLast, TextAutospace, TextSpacingTrim},
};

use super::{
    HorizontalEmphasisMark, HorizontalRubyBox, HorizontalWarichuBox, InlineSpan, PositionedRun,
    ShapedLine, ruby,
};

pub(super) fn resolve_last_line_align(align: TextAlign, align_last: TextAlignLast) -> TextAlign {
    match align_last {
        TextAlignLast::Auto => {
            if align == TextAlign::Justify {
                TextAlign::Start
            } else {
                align
            }
        }
        TextAlignLast::Start => TextAlign::Start,
        TextAlignLast::End => TextAlign::End,
        TextAlignLast::Left => TextAlign::Left,
        TextAlignLast::Right => TextAlign::Right,
        TextAlignLast::Center => TextAlign::Center,
        TextAlignLast::Justify => TextAlign::Justify,
    }
}

/// Distribute horizontal slack across ASCII word spaces (Latin), inter-glyph gaps (CJK),
/// or a weighted blend of both on mixed CJK/Latin lines so a single ASCII space never absorbs
/// all line slack.
pub(super) fn justify_line_runs(
    runs: &mut [PositionedRun],
    max_inline_pt: f32,
    force_justify: bool,
) -> f32 {
    let width: f32 = runs.iter().map(|r| r.advance_pt).sum();
    let slack = max_inline_pt - width;
    let max_slack_ratio = if force_justify { 0.95 } else { 0.70 };
    if slack <= 0.5 || slack >= max_inline_pt * max_slack_ratio || width <= 0.0 {
        return width;
    }

    let total_glyphs: usize = runs
        .iter()
        .filter(|r| {
            r.inline_math.is_none() && r.inline_ruby.is_none() && r.inline_warichu.is_none()
        })
        .map(|r| r.glyphs.len())
        .sum();
    if total_glyphs < 2 {
        return width;
    }

    // Collect non-final ASCII space glyphs and per-glyph characters (skipping atomic inline math/ruby/warichu).
    let mut glyph_meta: Vec<(usize, usize, Option<char>)> = Vec::with_capacity(total_glyphs);
    let mut space_positions = Vec::new();
    let mut fs_sum = 0.0_f32;
    let mut fs_count = 0usize;
    for (ri, run) in runs.iter().enumerate() {
        if run.inline_math.is_some() || run.inline_ruby.is_some() || run.inline_warichu.is_some() {
            continue;
        }
        fs_sum += run.font_size_pt;
        fs_count += 1;
        for (gi, glyph) in run.glyphs.iter().enumerate() {
            let ch = run
                .text
                .get(glyph.cluster as usize..)
                .and_then(|s| s.chars().next());
            let is_last = glyph_meta.len() + 1 == total_glyphs;
            if !is_last && ch == Some(' ') {
                space_positions.push((ri, gi));
            }
            glyph_meta.push((ri, gi, ch));
        }
    }

    let tiers = crate::ja::justification_gap_tiers(
        runs.iter()
            .filter(|r| {
                r.inline_math.is_none() && r.inline_ruby.is_none() && r.inline_warichu.is_none()
            })
            .map(|r| (r.text.as_str(), r.glyphs.as_slice())),
    );
    let avg_fs = if fs_count > 0 {
        fs_sum / fs_count as f32
    } else {
        10.0
    };
    let tier1_cap = (avg_fs * 0.25).max(1.5);

    if !space_positions.is_empty() {
        let mut cjk_t1 = Vec::new();
        let mut cjk_t2 = Vec::new();
        for idx in 0..total_glyphs.saturating_sub(1) {
            let tier = tiers.get(idx).copied().unwrap_or(0);
            if tier > 0 {
                let (ri, gi, cur_ch) = glyph_meta[idx];
                let next_ch = glyph_meta[idx + 1].2;
                let touches_space = cur_ch == Some(' ') || next_ch == Some(' ');
                let touches_non_ascii =
                    cur_ch.is_some_and(|c| !c.is_ascii()) || next_ch.is_some_and(|c| !c.is_ascii());
                if !touches_space && touches_non_ascii {
                    if tier == 1 {
                        cjk_t1.push((ri, gi));
                    } else {
                        cjk_t2.push((ri, gi));
                    }
                }
            }
        }

        if !cjk_t1.is_empty() || !cjk_t2.is_empty() {
            let max_space_add = (avg_fs * 0.25).max(2.2);
            let mut rem_slack = slack;
            // JLREQ §3.8.4 Priority 1: ASCII word spaces + CJK punctuation/autospace boundaries.
            let p1_weight = (space_positions.len() as f32) * 2.0 + (cjk_t1.len() as f32);
            if p1_weight > 0.0 {
                let unit = rem_slack / p1_weight;
                let space_add = if cjk_t2.is_empty() {
                    (unit * 2.0).min(max_space_add * 2.0)
                } else {
                    (unit * 2.0).min(max_space_add)
                };
                let t1_add = if cjk_t2.is_empty() {
                    unit.min(tier1_cap * 2.0)
                } else {
                    unit.min(tier1_cap)
                };
                for &(ri, gi) in &space_positions {
                    runs[ri].glyphs[gi].x_advance_pt += space_add;
                    runs[ri].advance_pt += space_add;
                }
                for &(ri, gi) in &cjk_t1 {
                    runs[ri].glyphs[gi].x_advance_pt += t1_add;
                    runs[ri].advance_pt += t1_add;
                }
                rem_slack = (rem_slack
                    - space_add * space_positions.len() as f32
                    - t1_add * cjk_t1.len() as f32)
                    .max(0.0);
            }
            // JLREQ §3.8.4 Priority 2: distribute remaining slack across ideograph/kana gaps.
            if rem_slack > 0.01 && !cjk_t2.is_empty() {
                let cjk_add = rem_slack / cjk_t2.len() as f32;
                for (ri, gi) in cjk_t2 {
                    runs[ri].glyphs[gi].x_advance_pt += cjk_add;
                    runs[ri].advance_pt += cjk_add;
                }
            } else if rem_slack > 0.01 && !space_positions.is_empty() {
                let extra = rem_slack / space_positions.len() as f32;
                for (ri, gi) in space_positions {
                    runs[ri].glyphs[gi].x_advance_pt += extra;
                    runs[ri].advance_pt += extra;
                }
            }
        } else {
            let extra = slack / space_positions.len() as f32;
            // A long following token can leave only one or two word spaces
            // to fill the line. Prefer a ragged edge to large holes in prose.
            // Explicit last-line justification remains under author control.
            if !force_justify
                && space_positions
                    .iter()
                    .any(|&(ri, _)| extra > runs[ri].font_size_pt * 0.5)
            {
                return width;
            }
            for (ri, gi) in space_positions {
                runs[ri].glyphs[gi].x_advance_pt += extra;
                runs[ri].advance_pt += extra;
            }
        }
    } else if total_glyphs >= 3 || (force_justify && total_glyphs >= 2) {
        let (deltas, _) = crate::ja::distribute_jlreq_justification(&tiers, slack, tier1_cap);
        let mut idx = 0usize;
        for run in runs.iter_mut() {
            if run.inline_math.is_some()
                || run.inline_ruby.is_some()
                || run.inline_warichu.is_some()
            {
                continue;
            }
            for glyph in &mut run.glyphs {
                let add = deltas.get(idx).copied().unwrap_or(0.0);
                if add > 0.0 {
                    glyph.x_advance_pt += add;
                    run.advance_pt += add;
                }
                idx += 1;
            }
        }
    }

    let mut cur_x = 0.0_f32;
    for r in runs.iter_mut() {
        r.inline_offset_pt = cur_x;
        cur_x += r.advance_pt;
    }
    cur_x
}

pub(super) fn apply_line_alignment(
    line: &mut ShapedLine,
    max_inline_pt: f32,
    align: TextAlign,
    force_justify: bool,
) {
    let width = line.inline_size_pt;
    match align {
        TextAlign::Justify => {
            line.inline_size_pt = justify_line_runs(&mut line.runs, max_inline_pt, force_justify);
        }
        TextAlign::Center => {
            let offset = ((max_inline_pt - width) * 0.5).max(0.0);
            if offset > 0.0 {
                for r in &mut line.runs {
                    r.inline_offset_pt += offset;
                }
            }
        }
        TextAlign::Right | TextAlign::End => {
            let offset = (max_inline_pt - width).max(0.0);
            if offset > 0.0 {
                for r in &mut line.runs {
                    r.inline_offset_pt += offset;
                }
            }
        }
        TextAlign::Start | TextAlign::Left => {}
    }
}

/// Track the same Japanese pair adjustments during fitting and final shaping.
/// Built-in punctuation blanks and positive gaps can be reduced in JLREQ §3.8.2–§3.8.3
/// priority order before pushing a kinsoku unit to the next line.
#[derive(Clone, Copy, Default)]
pub(super) struct JapaneseSpacing {
    pub(super) previous: Option<(char, f32)>,
    pub(super) delta: f32,
    pub(super) elastic: f32,
    pub(super) yakumono_shrink: f32,
    spacing_trim: TextSpacingTrim,
    autospace: TextAutospace,
    /// Optional override for line-start opening bracket half-width trimming (`Some(false)` for
    /// `ParagraphStartBracket::FullWidth` on line 0; `Some(true)` for `Flush`/`HalfWidth` on line 0).
    start_bracket_trim: Option<bool>,
}

impl JapaneseSpacing {
    pub(super) fn with_policy(
        spacing_trim: TextSpacingTrim,
        autospace: TextAutospace,
        start_bracket_trim: Option<bool>,
    ) -> Self {
        Self {
            previous: None,
            delta: 0.0,
            elastic: 0.0,
            yakumono_shrink: 0.0,
            spacing_trim,
            autospace,
            start_bracket_trim,
        }
    }

    fn should_trim_line_start(&self) -> bool {
        self.start_bracket_trim.unwrap_or(!matches!(
            self.spacing_trim,
            TextSpacingTrim::SpaceAll | TextSpacingTrim::SpaceFirst
        ))
    }

    pub(super) fn consume(&mut self, ch: char, size: f32) -> (f32, f32, f32) {
        use crate::ja::{
            JlreqCharClass, classify_jlreq, is_cluster_combining_mark, is_jlreq_opening_bracket,
            jlreq_divided_punct_after_em, jlreq_interior_shrink_em, vertical_yakumono_kerning_em,
        };
        if is_cluster_combining_mark(ch) {
            return (0.0, 0.0, 0.0);
        }
        let previous = self.previous.replace((ch, size));
        let mut shrink_prev = 0.0_f32;
        let mut shrink_cur = 0.0_f32;
        let adjustment = if let Some((prev, fs)) = previous {
            let japanese = |c| classify_jlreq(c) == JlreqCharClass::FullwidthIdeograph;
            let em = fs.min(size);
            if (japanese(prev) && self.autospace.spaces_ideograph_and(ch))
                || (japanese(ch) && self.autospace.spaces_ideograph_and(prev))
            {
                0.25 * em
            } else if self.spacing_trim == TextSpacingTrim::SpaceAll {
                0.0
            } else {
                let div = jlreq_divided_punct_after_em(prev, ch);
                if div > 0.0 {
                    div * em
                } else {
                    let kern = vertical_yakumono_kerning_em(prev, ch) * em;
                    if kern == 0.0 {
                        let (sa, sb) = jlreq_interior_shrink_em(prev, ch);
                        shrink_prev = sa * fs;
                        shrink_cur = sb * size;
                        self.yakumono_shrink += shrink_prev + shrink_cur;
                    }
                    kern
                }
            }
        } else if self.should_trim_line_start() && is_jlreq_opening_bracket(ch) {
            -size * 0.5
        } else {
            0.0
        };
        self.delta += adjustment;
        self.elastic += adjustment.max(0.0);
        (adjustment, shrink_prev, shrink_cur)
    }

    pub(super) fn end_space(&self) -> f32 {
        use crate::ja::{JlreqCharClass, classify_jlreq};
        if self.spacing_trim == TextSpacingTrim::SpaceAll {
            return 0.0;
        }
        match self.previous {
            Some((ch, fs))
                if matches!(
                    classify_jlreq(ch),
                    JlreqCharClass::ClosingBracket | JlreqCharClass::CommaPeriod
                ) =>
            {
                fs * 0.5
            }
            _ => 0.,
        }
    }
}

fn adjust_japanese_runs(
    runs: &mut [PositionedRun],
    limit: f32,
    spacing_trim: TextSpacingTrim,
    autospace: TextAutospace,
    start_bracket_trim: Option<bool>,
) {
    let mut spacing = JapaneseSpacing::with_policy(spacing_trim, autospace, start_bracket_trim);
    let mut gaps = Vec::new();
    // `(run_idx, glyph_idx, max_shrink_pt, shift_ink)` for interior built-in punctuation spaces.
    let mut interior_shrinks: Vec<(usize, usize, f32, bool)> = Vec::new();
    let mut last: Option<(usize, usize)> = None;
    for (ri, run) in runs.iter_mut().enumerate() {
        if run.inline_math.is_some() || run.inline_ruby.is_some() || run.inline_warichu.is_some() {
            spacing.previous = Some((' ', 0.));
            last = None;
            continue;
        }
        let mut cluster = None;
        for (gi, g) in run.glyphs.iter_mut().enumerate() {
            if cluster == Some(g.cluster) {
                continue;
            }
            cluster = Some(g.cluster);
            let Some(ch) = run
                .text
                .get(g.cluster as usize..)
                .and_then(|t| t.chars().next())
            else {
                continue;
            };
            let (raw_shift, shrink_prev, shrink_cur) = spacing.consume(ch, run.font_size_pt);
            // Residual advance normalization: when OpenType `palt`/`halt` already compressed
            // a punctuation glyph toward 0.5em, never double-trim below 0.5em.
            let shift = if raw_shift < 0.0 {
                let min_adv = run.font_size_pt * 0.5;
                -(-raw_shift).min((g.x_advance_pt - min_adv).max(0.0))
            } else {
                raw_shift
            };
            // Shift the ink and the advance together so subsequent glyphs follow.
            g.x_offset_pt += shift;
            g.x_advance_pt += shift;
            run.advance_pt += shift;
            if shift > 0. {
                gaps.push((ri, gi, shift));
            }
            if shrink_prev > 0.0
                && let Some((pri, pgi)) = last
            {
                interior_shrinks.push((pri, pgi, shrink_prev, false));
            }
            if shrink_cur > 0.0 {
                interior_shrinks.push((ri, gi, shrink_cur, true));
            }
            last = Some((ri, gi));
        }
    }
    let excess = runs.iter().map(|r| r.advance_pt).sum::<f32>() - limit;
    if excess <= 0. {
        return;
    }
    let mut needed = excess;
    // Step 1 (JLREQ §3.8.2): remove the trailing blank half of an end closing mark/comma/period.
    if let Some((ri, gi)) = last {
        let r = &mut runs[ri];
        let g = &mut r.glyphs[gi];
        let trim = needed
            .min(spacing.end_space())
            .min((g.x_advance_pt - r.font_size_pt * 0.5).max(0.));
        g.x_advance_pt -= trim;
        r.advance_pt -= trim;
        needed -= trim;
    }
    // Step 2 (JLREQ §3.8.2–§3.8.3): compress interior built-in punctuation spaces proportionally
    // without ever collapsing any glyph below 0.5em.
    if needed > 0.0 && !interior_shrinks.is_empty() {
        let avail: Vec<(usize, usize, f32, bool)> = interior_shrinks
            .into_iter()
            .filter_map(|(ri, gi, cap, shift_ink)| {
                let r = &runs[ri];
                let room = (r.glyphs[gi].x_advance_pt - r.font_size_pt * 0.5).max(0.0);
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
                let room = (g.x_advance_pt - r.font_size_pt * 0.5).max(0.0);
                let trim = (usable * ratio).min(room);
                if trim > 0.0 {
                    if shift_ink {
                        g.x_offset_pt -= trim;
                    }
                    g.x_advance_pt -= trim;
                    r.advance_pt -= trim;
                    needed = (needed - trim).max(0.0);
                }
            }
        }
    }
    // Step 3 (JLREQ §3.8.3): recover elastic positive gaps (autospace & divided punctuation).
    if needed > 0. && spacing.elastic > 0. {
        let ratio = (needed / spacing.elastic).min(1.);
        for (ri, gi, gap) in gaps {
            let trim = gap * ratio;
            let r = &mut runs[ri];
            r.glyphs[gi].x_offset_pt -= trim;
            r.glyphs[gi].x_advance_pt -= trim;
            r.advance_pt -= trim;
        }
    }
}

pub(super) struct PendingLine {
    pub(super) spacing: Option<JapaneseSpacing>,
    pub(super) spacing_trim: TextSpacingTrim,
    pub(super) autospace: TextAutospace,
    pub(super) start_bracket_trim: Option<bool>,
    pub(super) limit: f32,
    pub(super) runs: Vec<PositionedRun>,
    pub(super) footnote_calls: Vec<(usize, BoxId)>,
    pub(super) cursor_x: f32,
    pub(super) ascent_pt: f32,
    pub(super) descent_pt: f32,
    pub(super) line_height_pt: f32,
    pub(super) has_preserve_ws: bool,
}

pub(super) fn effective_horizontal_cjk_features(
    base: &[OpenTypeFeature],
    trim: TextSpacingTrim,
) -> std::borrow::Cow<'_, [OpenTypeFeature]> {
    match trim {
        TextSpacingTrim::SpaceAll => {
            let mut out = base.to_vec();
            for tag in [*b"chws", *b"halt", *b"palt"] {
                if !out.iter().any(|f| f.tag == tag) {
                    out.push(OpenTypeFeature::new(tag, 0));
                }
            }
            std::borrow::Cow::Owned(crate::font::canonicalize_features(&out))
        }
        TextSpacingTrim::TrimAll => {
            if base.iter().any(|f| f.tag == *b"halt" || f.tag == *b"palt") {
                std::borrow::Cow::Borrowed(base)
            } else {
                let mut out = base.to_vec();
                out.push(OpenTypeFeature::new(*b"halt", 1));
                std::borrow::Cow::Owned(crate::font::canonicalize_features(&out))
            }
        }
        _ => std::borrow::Cow::Borrowed(base),
    }
}

pub(super) fn word_spacing_delta(text: &str, word_spacing_pt: f32) -> f32 {
    if word_spacing_pt.abs() <= 0.001 {
        return 0.0;
    }
    let spaces = text
        .chars()
        .filter(|&c| c == ' ' || c == '\u{00A0}')
        .count();
    spaces as f32 * word_spacing_pt
}

pub(super) fn apply_letter_spacing(
    glyphs: &mut [ShapedGlyph],
    base_advance: f32,
    letter_spacing_pt: f32,
) -> f32 {
    apply_letter_and_word_spacing("", glyphs, base_advance, letter_spacing_pt, 0.0)
}

pub(super) fn apply_letter_and_word_spacing(
    text: &str,
    glyphs: &mut [ShapedGlyph],
    base_advance: f32,
    letter_spacing_pt: f32,
    word_spacing_pt: f32,
) -> f32 {
    if (letter_spacing_pt.abs() <= 0.001 && word_spacing_pt.abs() <= 0.001) || glyphs.is_empty() {
        return base_advance;
    }
    let mut adv = base_advance;
    for g in glyphs.iter_mut() {
        let mut delta = letter_spacing_pt;
        if word_spacing_pt.abs() > 0.001
            && let Some(ch) = text
                .get(g.cluster as usize..)
                .and_then(|s| s.chars().next())
            && (ch == ' ' || ch == '\u{00A0}')
        {
            delta += word_spacing_pt;
        }
        if delta.abs() > 0.001 {
            let next = (g.x_advance_pt + delta).max(0.0);
            adv += next - g.x_advance_pt;
            g.x_advance_pt = next;
        }
    }
    adv.max(0.0)
}

impl PendingLine {
    pub(super) fn new(
        strict: bool,
        spacing_trim: TextSpacingTrim,
        autospace: TextAutospace,
        start_bracket_trim: Option<bool>,
        limit: f32,
    ) -> Self {
        Self {
            spacing: strict
                .then(|| JapaneseSpacing::with_policy(spacing_trim, autospace, start_bracket_trim)),
            spacing_trim,
            autospace,
            start_bracket_trim,
            limit,
            runs: Vec::new(),
            footnote_calls: Vec::new(),
            cursor_x: 0.0,
            ascent_pt: 0.0,
            descent_pt: 0.0,
            line_height_pt: 0.0,
            has_preserve_ws: false,
        }
    }

    pub(super) fn next_line(&self, limit: f32) -> Self {
        Self::new(
            self.spacing.is_some(),
            self.spacing_trim,
            self.autospace,
            None,
            limit,
        )
    }

    pub(super) fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    pub(super) fn push_run(
        &mut self,
        run_text: &str,
        font_id: FontId,
        span: &InlineSpan,
        session: &mut crate::font::ShapingSession<'_>,
        line_height_override: Option<f32>,
        premeasured_adv: Option<f32>,
    ) {
        let fonts = session.bundle();
        if span.preserve_whitespace {
            self.has_preserve_ws = true;
        } else if let Some(spacing) = &mut self.spacing {
            for c in run_text.chars() {
                self.cursor_x += spacing.consume(c, span.font_size_pt).0;
            }
        }
        if let Some(fc) = span.footnote_call
            && !self.footnote_calls.contains(&fc)
        {
            self.footnote_calls.push(fc);
        }
        let eff_fs = fonts.effective_font_size(font_id, span.font_size_pt);
        let resolved_vars = fonts.resolve_variations(
            font_id,
            eff_fs,
            span.font_weight,
            span.optical_sizing == FontOpticalSizing::Auto,
            &span.font_variations,
        );
        let eff_features =
            effective_horizontal_cjk_features(&span.font_features, self.spacing_trim);
        let is_rtl = span.bidi_level % 2 == 1;
        let adv = premeasured_adv.unwrap_or_else(|| {
            (session.measure_run_advance_full(
                font_id,
                run_text,
                eff_fs,
                is_rtl,
                &eff_features,
                &resolved_vars,
                span.lang.as_deref(),
                span.letter_spacing_pt,
            ) + word_spacing_delta(run_text, span.word_spacing_pt))
            .max(0.0)
        });
        let m = fonts.metrics(font_id, span.font_size_pt);
        self.ascent_pt = self.ascent_pt.max(m.ascent_pt);
        self.descent_pt = self.descent_pt.max(m.descent_pt);

        let emphasis_mark = span.emphasis_mark.map(|m_ch| {
            let em_fs = (span.font_size_pt * 0.5).max(4.5);
            let resolved = crate::ja::resolve_emphasis_glyph(m_ch, fonts);
            let m_fid = fonts
                .select_font_for_char_family(
                    resolved,
                    span.font_family.as_deref(),
                    false,
                    false,
                    false,
                )
                .unwrap_or(font_id);
            let mut m_buf = [0u8; 4];
            let m_str = resolved.encode_utf8(&mut m_buf);
            let m_shaped = fonts.shape_run(m_fid, m_str, em_fs);
            let em_m = fonts.metrics(m_fid, em_fs);
            let em_asc = if em_m.ascent_pt > 0.0 {
                em_m.ascent_pt
            } else {
                em_fs * 0.85
            };
            let em_desc = if em_m.descent_pt > 0.0 {
                em_m.descent_pt
            } else {
                em_fs * 0.25
            };
            let gap = (span.font_size_pt * 0.08).max(0.6);
            let y_offset_pt = if span.emphasis_position.horizontal_is_under() {
                self.descent_pt = self.descent_pt.max(m.descent_pt + gap + em_asc + em_desc);
                m.descent_pt + gap + em_asc
            } else {
                self.ascent_pt = self.ascent_pt.max(m.ascent_pt + gap + em_desc + em_asc);
                -(m.ascent_pt + gap + em_desc)
            };
            HorizontalEmphasisMark {
                font_id: m_fid,
                font_size_pt: em_fs,
                text: m_str.to_owned(),
                glyphs: m_shaped.glyphs,
                advance_pt: m_shaped.advance_pt,
                y_offset_pt,
                color: span.emphasis_color.clone(),
            }
        });

        let lh = line_height_override
            .map(|mult| span.font_size_pt * mult)
            .unwrap_or(m.line_height_pt)
            .max(m.ascent_pt + m.descent_pt);
        self.line_height_pt = self
            .line_height_pt
            .max(lh)
            .max(self.ascent_pt + self.descent_pt + 1.5);

        let face_shift_pt = -(fonts.face_baseline_shift_em(font_id) * span.font_size_pt);
        let baseline_shift_pt = face_shift_pt
            + if span.superscript {
                -(span.font_size_pt * 0.35)
            } else if span.subscript {
                span.font_size_pt * 0.22
            } else {
                0.0
            };
        self.runs.push(PositionedRun {
            font_id,
            font_size_pt: eff_fs,
            font_features: eff_features.into_owned(),
            font_variations: resolved_vars,
            bidi_level: span.bidi_level,
            lang: span.lang.clone(),
            color: span.color,
            paint: span.paint.clone(),
            text: run_text.to_owned(),
            glyphs: Vec::new(),
            inline_offset_pt: self.cursor_x,
            advance_pt: adv,
            baseline_shift_pt,
            href: span.href.clone(),
            underline: span.underline,
            line_through: span.line_through,
            underline_offset_pt: span.underline_offset_pt,
            decoration_thickness_pt: span.decoration_thickness_pt,
            decoration_style: span.decoration_style,
            decoration_color: span.decoration_color.clone(),
            underline_position: span.underline_position,
            inline_bg: span.inline_bg.clone(),
            inline_border: span.inline_border.clone(),
            letter_spacing_pt: span.letter_spacing_pt,
            word_spacing_pt: span.word_spacing_pt,
            inline_math: None,
            inline_ruby: None,
            inline_warichu: None,
            emphasis_mark,
            overprint: span.overprint,
            processing_step: span.processing_step.clone(),
            text_shadow: span.text_shadow.clone(),
        });
        self.cursor_x += adv;
    }

    pub(super) fn push_math_box(
        &mut self,
        math: crate::math::MathBox,
        span: &InlineSpan,
        line_height_override: Option<f32>,
    ) {
        if let Some(fc) = span.footnote_call
            && !self.footnote_calls.contains(&fc)
        {
            self.footnote_calls.push(fc);
        }
        let adv = math.width_pt;
        self.ascent_pt = self.ascent_pt.max(math.ascent_pt + 1.0);
        self.descent_pt = self.descent_pt.max(math.descent_pt + 1.0);
        let min_lh = line_height_override
            .map(|mult| span.font_size_pt * mult)
            .unwrap_or(span.font_size_pt * 1.35);
        self.line_height_pt = self
            .line_height_pt
            .max(min_lh)
            .max(self.ascent_pt + self.descent_pt + 2.0);
        self.runs.push(PositionedRun {
            font_id: FontId(0),
            font_size_pt: span.font_size_pt,
            font_features: Vec::new(),
            font_variations: Vec::new(),
            bidi_level: span.bidi_level,
            lang: span.lang.clone(),
            color: span.color,
            paint: span.paint.clone(),
            text: String::new(),
            glyphs: Vec::new(),
            inline_offset_pt: self.cursor_x,
            advance_pt: adv,
            baseline_shift_pt: 0.0,
            href: span.href.clone(),
            underline: span.underline,
            line_through: span.line_through,
            underline_offset_pt: span.underline_offset_pt,
            decoration_thickness_pt: span.decoration_thickness_pt,
            decoration_style: span.decoration_style,
            decoration_color: span.decoration_color.clone(),
            underline_position: span.underline_position,
            inline_bg: span.inline_bg.clone(),
            inline_border: span.inline_border.clone(),
            letter_spacing_pt: 0.0,
            word_spacing_pt: 0.0,
            inline_math: Some(math),
            inline_ruby: None,
            inline_warichu: None,
            emphasis_mark: None,
            overprint: span.overprint,
            processing_step: span.processing_step.clone(),
            text_shadow: None,
        });
        self.cursor_x += adv;
    }

    pub(super) fn push_ruby_box(
        &mut self,
        ruby: HorizontalRubyBox,
        span: &InlineSpan,
        line_height_override: Option<f32>,
        fonts: &FontBundle,
    ) {
        if let Some(fc) = span.footnote_call
            && !self.footnote_calls.contains(&fc)
        {
            self.footnote_calls.push(fc);
        }
        let adv = ruby.width_pt;
        self.ascent_pt = self.ascent_pt.max(ruby.ascent_pt);
        self.descent_pt = self.descent_pt.max(ruby.descent_pt);
        let emphasis_mark = if span.secondary_ruby.is_none() {
            span.emphasis_mark.map(|m_ch| {
                let em_fs = (span.font_size_pt * 0.5).max(4.5);
                let resolved = crate::ja::resolve_emphasis_glyph(m_ch, fonts);
                let m_fid = fonts
                    .select_font_for_char_family(
                        resolved,
                        span.font_family.as_deref(),
                        false,
                        false,
                        false,
                    )
                    .unwrap_or(FontId(0));
                let mut m_buf = [0u8; 4];
                let m_str = resolved.encode_utf8(&mut m_buf);
                let m_shaped = fonts.shape_run(m_fid, m_str, em_fs);
                let em_m = fonts.metrics(m_fid, em_fs);
                let em_asc = if em_m.ascent_pt > 0.0 {
                    em_m.ascent_pt
                } else {
                    em_fs * 0.85
                };
                let em_desc = if em_m.descent_pt > 0.0 {
                    em_m.descent_pt
                } else {
                    em_fs * 0.25
                };
                let gap = (span.font_size_pt * 0.08).max(0.6);
                let base_m = fonts.metrics(
                    ruby.base_runs
                        .first()
                        .map(|r| r.font_id)
                        .unwrap_or(FontId(0)),
                    span.font_size_pt,
                );
                let y_offset_pt = match ruby.position {
                    crate::style::RubyPosition::Over => {
                        self.descent_pt = self
                            .descent_pt
                            .max(base_m.descent_pt + gap + em_asc + em_desc);
                        base_m.descent_pt + gap + em_asc
                    }
                    crate::style::RubyPosition::Under => {
                        self.ascent_pt = self
                            .ascent_pt
                            .max(base_m.ascent_pt + gap + em_desc + em_asc);
                        -(base_m.ascent_pt + gap + em_desc)
                    }
                };
                HorizontalEmphasisMark {
                    font_id: m_fid,
                    font_size_pt: em_fs,
                    text: m_str.to_owned(),
                    glyphs: m_shaped.glyphs,
                    advance_pt: m_shaped.advance_pt,
                    y_offset_pt,
                    color: span.emphasis_color.clone(),
                }
            })
        } else {
            None
        };
        let min_lh = line_height_override
            .map(|mult| span.font_size_pt * mult)
            .unwrap_or(span.font_size_pt * 1.35);
        self.line_height_pt = self
            .line_height_pt
            .max(min_lh)
            .max(self.ascent_pt + self.descent_pt + 1.5);
        self.runs.push(PositionedRun {
            font_id: FontId(0),
            font_size_pt: span.font_size_pt,
            font_features: Vec::new(),
            font_variations: Vec::new(),
            bidi_level: span.bidi_level,
            lang: span.lang.clone(),
            color: span.color,
            paint: span.paint.clone(),
            text: String::new(),
            glyphs: Vec::new(),
            inline_offset_pt: self.cursor_x,
            advance_pt: adv,
            baseline_shift_pt: 0.0,
            href: span.href.clone(),
            underline: span.underline,
            line_through: span.line_through,
            underline_offset_pt: span.underline_offset_pt,
            decoration_thickness_pt: span.decoration_thickness_pt,
            decoration_style: span.decoration_style,
            decoration_color: span.decoration_color.clone(),
            underline_position: span.underline_position,
            inline_bg: span.inline_bg.clone(),
            inline_border: span.inline_border.clone(),
            letter_spacing_pt: 0.0,
            word_spacing_pt: 0.0,
            inline_math: None,
            inline_ruby: Some(ruby),
            inline_warichu: None,
            emphasis_mark,
            overprint: span.overprint,
            processing_step: span.processing_step.clone(),
            text_shadow: None,
        });
        self.cursor_x += adv;
    }

    pub(super) fn push_warichu_box(
        &mut self,
        warichu: HorizontalWarichuBox,
        span: &InlineSpan,
        line_height_override: Option<f32>,
    ) {
        if let Some(fc) = span.footnote_call
            && !self.footnote_calls.contains(&fc)
        {
            self.footnote_calls.push(fc);
        }
        let adv = warichu.width_pt;
        self.ascent_pt = self.ascent_pt.max(warichu.ascent_pt);
        self.descent_pt = self.descent_pt.max(warichu.descent_pt);
        let min_lh = line_height_override
            .map(|mult| span.font_size_pt * mult)
            .unwrap_or(span.font_size_pt * 1.35);
        self.line_height_pt = self
            .line_height_pt
            .max(min_lh)
            .max(self.ascent_pt + self.descent_pt + 1.5);
        self.runs.push(PositionedRun {
            font_id: FontId(0),
            font_size_pt: span.font_size_pt,
            font_features: Vec::new(),
            font_variations: Vec::new(),
            bidi_level: span.bidi_level,
            lang: span.lang.clone(),
            color: span.color,
            paint: span.paint.clone(),
            text: String::new(),
            glyphs: Vec::new(),
            inline_offset_pt: self.cursor_x,
            advance_pt: adv,
            baseline_shift_pt: 0.0,
            href: span.href.clone(),
            underline: span.underline,
            line_through: span.line_through,
            underline_offset_pt: span.underline_offset_pt,
            decoration_thickness_pt: span.decoration_thickness_pt,
            decoration_style: span.decoration_style,
            decoration_color: span.decoration_color.clone(),
            underline_position: span.underline_position,
            inline_bg: span.inline_bg.clone(),
            inline_border: span.inline_border.clone(),
            letter_spacing_pt: 0.0,
            word_spacing_pt: 0.0,
            inline_math: None,
            inline_ruby: None,
            inline_warichu: Some(warichu),
            emphasis_mark: None,
            overprint: span.overprint,
            processing_step: span.processing_step.clone(),
            text_shadow: None,
        });
        self.cursor_x += adv;
    }

    pub(super) fn trim_trailing_space(&mut self) {
        while let Some(last) = self.runs.last_mut() {
            if last.inline_math.is_none()
                && last.inline_ruby.is_none()
                && last.inline_warichu.is_none()
                && last.text.chars().all(|c| c == ' ')
            {
                self.cursor_x = (self.cursor_x - last.advance_pt).max(0.0);
                self.runs.pop();
            } else {
                break;
            }
        }
    }

    pub(super) fn finish(
        mut self,
        trim_end: bool,
        session: &mut crate::font::ShapingSession<'_>,
    ) -> ShapedLine {
        if trim_end {
            self.trim_trailing_space();
        }
        // Coalesce contiguous runs sharing style metadata first, then shape each merged run once
        // (avoids O(words^2) intermediate re-shaping while preserving clean PDF text extraction).
        let mut merged: Vec<PositionedRun> = Vec::with_capacity(self.runs.len());
        for run in self.runs.drain(..) {
            if let Some(last) = merged.last_mut()
                && last.inline_math.is_none()
                && run.inline_math.is_none()
                && last.inline_ruby.is_none()
                && run.inline_ruby.is_none()
                && last.inline_warichu.is_none()
                && run.inline_warichu.is_none()
                && last.font_id == run.font_id
                && (last.font_size_pt - run.font_size_pt).abs() < 0.001
                && last.font_features == run.font_features
                && last.font_variations == run.font_variations
                && last.bidi_level == run.bidi_level
                && last.lang == run.lang
                && (last.baseline_shift_pt - run.baseline_shift_pt).abs() < 0.01
                && (last.letter_spacing_pt - run.letter_spacing_pt).abs() < 0.001
                && (last.word_spacing_pt - run.word_spacing_pt).abs() < 0.001
                && last.color == run.color
                && last.paint == run.paint
                && last.href == run.href
                && last.underline == run.underline
                && last.line_through == run.line_through
                && last.decoration_style == run.decoration_style
                && last.decoration_color == run.decoration_color
                && last.underline_position == run.underline_position
                && last.inline_bg == run.inline_bg
                && last.inline_border == run.inline_border
                && last.emphasis_mark == run.emphasis_mark
                && last.text_shadow == run.text_shadow
            {
                last.text.push_str(&run.text);
            } else {
                merged.push(run);
            }
        }
        for run in &mut merged {
            if run.inline_math.is_none()
                && run.inline_ruby.is_none()
                && run.inline_warichu.is_none()
                && run.glyphs.is_empty()
                && !run.text.is_empty()
            {
                let is_rtl = run.bidi_level % 2 == 1;
                let mut shaped = session.shape_run_full(
                    run.font_id,
                    &run.text,
                    run.font_size_pt,
                    is_rtl,
                    &run.font_features,
                    &run.font_variations,
                    run.lang.as_deref(),
                );
                run.advance_pt = apply_letter_and_word_spacing(
                    &run.text,
                    &mut shaped.glyphs,
                    shaped.advance_pt,
                    run.letter_spacing_pt,
                    run.word_spacing_pt,
                );
                run.glyphs = shaped.glyphs;
            }
        }
        // JLREQ §3.3.3 & §3.3.4: apply horizontal ruby overhang over eligible adjacent kana/kanji
        // and line-start shoulder / line-end foot alignment before finalizing run X offsets.
        apply_line_ruby_overhang(&mut merged);
        // JLREQ §3.1.5: half-width line-start opening bracket kerning (行頭始め括弧半角起こし)
        // on wrapped prose lines (skip preserve_whitespace / <pre> blocks).
        if self.spacing.is_some() && !self.has_preserve_ws {
            adjust_japanese_runs(
                &mut merged,
                self.limit,
                self.spacing_trim,
                self.autospace,
                self.start_bracket_trim,
            );
        } else if trim_end
            && !self.has_preserve_ws
            && self.start_bracket_trim.unwrap_or(!matches!(
                self.spacing_trim,
                TextSpacingTrim::SpaceAll | TextSpacingTrim::SpaceFirst
            ))
            && let Some(first_run) = merged.first_mut()
            && first_run.inline_math.is_none()
            && first_run.inline_ruby.is_none()
            && first_run.inline_warichu.is_none()
            && first_run
                .text
                .chars()
                .next()
                .is_some_and(crate::ja::is_jlreq_opening_bracket)
        {
            let clusters = crate::ja::iter_ivs_clusters(&first_run.text);
            if clusters.len() == first_run.glyphs.len() {
                let leading_open = clusters
                    .iter()
                    .take_while(|c| crate::ja::is_jlreq_opening_bracket(c.base))
                    .count();
                for g in first_run.glyphs.iter_mut().take(leading_open) {
                    let trim = (first_run.font_size_pt * 0.5)
                        .min((g.x_advance_pt - first_run.font_size_pt * 0.5).max(0.0));
                    if trim > 0.0 {
                        g.x_offset_pt -= trim;
                        g.x_advance_pt -= trim;
                        first_run.advance_pt = (first_run.advance_pt - trim).max(0.0);
                    }
                }
            }
        }
        // UAX #9 Rule L2: reorder visual runs on any line containing RTL levels.
        if merged.iter().any(|r| r.bidi_level > 0) {
            let levels: Vec<u8> = merged.iter().map(|r| r.bidi_level).collect();
            crate::bidi::reorder_visual_runs(&mut merged, &levels);
        }
        let mut cur_x = 0.0_f32;
        for r in &mut merged {
            r.inline_offset_pt = cur_x;
            cur_x += r.advance_pt;
        }
        ShapedLine {
            runs: merged,
            inline_size_pt: cur_x,
            ascent_pt: self.ascent_pt,
            descent_pt: self.descent_pt,
            line_height_pt: self.line_height_pt,
            footnote_calls: self.footnote_calls,
        }
    }
}

/// Apply JLREQ §3.3.3 overhang and §3.3.4 line-start shoulder / line-end foot alignment to any
/// horizontal ruby boxes on a finalized line.
pub(super) fn apply_line_ruby_overhang(merged: &mut [PositionedRun]) {
    let n = merged.len();
    for ri in 0..n {
        let Some((nat_base_w, max_ruby_w, ruby_fs, allow_overhang)) =
            merged[ri].inline_ruby.as_ref().map(|r| {
                (
                    r.natural_base_width_pt,
                    r.width_pt,
                    r.ruby_font_size_pt,
                    r.allow_overhang,
                )
            })
        else {
            continue;
        };
        if !allow_overhang || max_ruby_w <= nat_base_w + 0.01 {
            continue;
        }
        let excess = max_ruby_w - nat_base_w;
        let is_line_start = ri == 0;
        let is_line_end = ri + 1 == n;

        let neighbor_cap = |idx: usize, take_last: bool, shared: bool| -> f32 {
            let r = &merged[idx];
            if r.inline_math.is_some()
                || r.inline_ruby.is_some()
                || r.inline_warichu.is_some()
                || r.glyphs.is_empty()
            {
                return 0.0;
            }
            let clusters = crate::ja::iter_ivs_clusters(&r.text);
            let ch = if take_last {
                clusters.last().map(|c| c.base)
            } else {
                clusters.first().map(|c| c.base)
            };
            let Some(ch) = ch else {
                return 0.0;
            };
            let mut cap = crate::ja::ruby_overhang_limit_ruby_em(ch) * ruby_fs;
            if cap <= 0.0 {
                return 0.0;
            }
            if shared {
                cap *= 0.5;
            }
            let glyph_adv = if take_last {
                r.glyphs.last().map_or(0.0, |g| g.x_advance_pt)
            } else {
                r.glyphs.first().map_or(0.0, |g| g.x_advance_pt)
            };
            cap.min(glyph_adv * 0.5).max(0.0)
        };

        let over_b = if ri > 0 {
            let prev_single = crate::ja::iter_ivs_clusters(&merged[ri - 1].text).len() == 1;
            let shared_prev = prev_single && ri >= 2 && merged[ri - 2].inline_ruby.is_some();
            let want = if is_line_end && !is_line_start {
                excess
            } else {
                excess * 0.5
            };
            want.min(neighbor_cap(ri - 1, true, shared_prev))
        } else {
            0.0
        };
        let over_a = if ri + 1 < n {
            let next_single = crate::ja::iter_ivs_clusters(&merged[ri + 1].text).len() == 1;
            let shared_next = next_single && ri + 2 < n && merged[ri + 2].inline_ruby.is_some();
            let want = if is_line_start && !is_line_end {
                excess
            } else {
                excess * 0.5
            };
            want.min(neighbor_cap(ri + 1, false, shared_next))
        } else {
            0.0
        };

        if let Some(ruby) = merged[ri].inline_ruby.as_mut() {
            ruby::apply_horizontal_ruby_overhang(ruby, over_b, over_a, is_line_start, is_line_end);
            merged[ri].advance_pt = ruby.width_pt;
        }
    }
}
