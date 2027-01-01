// SPDX-License-Identifier: MIT OR Apache-2.0

//! Horizontal Knuth-Plass (`text-wrap: pretty`) and balanced (`text-wrap: balance`) paragraph adapter.

use icu_segmenter::LineSegmenterBorrowed;

use crate::{
    font::FontId,
    ja::{JlreqCharClass, classify_jlreq, vertical_yakumono_kerning_em},
    linebreak::{BreakItem, BreakParams, GlueTier, pt_to_sp, solve_balanced, solve_knuth_plass},
    style::{LineBreak, TextAlign, TextSpacingTrim, TextWrap},
};

use super::{
    HorizontalRubyBox, HorizontalTextPolicy, InlineLayoutOptions, InlineSpan, PendingLine,
    ShapedLine, collapse_whitespace, layout_horizontal_ruby, measure_run_width, split_by_font,
};

const SOFT_HYPHEN: char = '\u{00AD}';

enum OptUnit<'a> {
    /// Non-empty text runs forming one unbreakable box (without trailing ASCII spaces).
    TextRuns {
        runs: Vec<(FontId, String, &'a InlineSpan)>,
    },
    /// Discardable ASCII space glue between words.
    Space {
        font_id: FontId,
        span: &'a InlineSpan,
    },
    /// Optional soft hyphen break point (`&shy;` / U+00AD).
    SoftHyphen {
        font_id: FontId,
        span: &'a InlineSpan,
    },
    /// Atomic inline horizontal ruby box.
    Ruby {
        ruby: HorizontalRubyBox,
        span: &'a InlineSpan,
    },
    /// Atomic inline 2D math box.
    Math {
        math: crate::math::MathBox,
        span: &'a InlineSpan,
    },
}

type StyledPiece<'t, 'a> = (&'t str, &'a InlineSpan);

/// Attempt optimal (`pretty`) or balanced (`balance`) horizontal paragraph layout.
///
/// Returns `None` when the paragraph contains constructs requiring greedy handling (e.g.
/// `preserve_whitespace` / explicit newlines, or an unbreakable box exceeding the measure),
/// allowing the caller to fall back cleanly to the greedy wrapper.
#[allow(clippy::too_many_arguments)]
pub(super) fn try_layout_horizontal_optimal<'a>(
    spans: &'a [InlineSpan],
    max_w: f32,
    first_max_w: f32,
    indent: f32,
    first_start_bracket_trim: Option<bool>,
    opts: InlineLayoutOptions,
    policy: HorizontalTextPolicy,
    widow_chars: u8,
    segmenter: &LineSegmenterBorrowed<'_>,
    session: &mut crate::font::ShapingSession<'_>,
) -> Option<Vec<ShapedLine>> {
    let fonts = session.bundle();
    if spans
        .iter()
        .any(|s| s.preserve_whitespace || s.inline_warichu.is_some())
    {
        return None;
    }

    let mut break_items: Vec<BreakItem> = Vec::new();
    let mut item_units: Vec<Option<OptUnit<'a>>> = Vec::new();
    let mut prev_text_meta: Option<(char, f32)> = None;
    let mut last_was_box = false;

    let push_pair = |items: &mut Vec<BreakItem>,
                     units: &mut Vec<Option<OptUnit<'a>>>,
                     bi: BreakItem,
                     unit: Option<OptUnit<'a>>| {
        items.push(bi);
        units.push(unit);
    };

    let mut iter = spans.iter().peekable();
    while let Some(span) = iter.next() {
        if let Some(ref ruby) = span.inline_ruby {
            let ruby_box = if let Some(ref secondary) = span.secondary_ruby {
                super::layout_horizontal_double_ruby(ruby, secondary, span, fonts)
            } else {
                layout_horizontal_ruby(ruby, span, fonts)
            };
            if ruby_box.width_pt <= 0.0 && ruby_box.base_runs.is_empty() {
                continue;
            }
            if last_was_box {
                let em = span.font_size_pt.max(6.0);
                push_pair(
                    &mut break_items,
                    &mut item_units,
                    BreakItem::glue(0.0, em * 0.15, 0.0, GlueTier::Ideograph),
                    None,
                );
            }
            if span.secondary_ruby.is_none() && ruby_box.width_pt > max_w * 0.35 {
                let parts = super::split_group_ruby_graphemes(&ruby.base_text, &ruby.ruby_text);
                if parts.len() >= 2 {
                    for (p_idx, (sub_base, sub_ruby)) in parts.into_iter().enumerate() {
                        if p_idx > 0 {
                            push_pair(
                                &mut break_items,
                                &mut item_units,
                                BreakItem::penalty(0.0, 250, false),
                                None,
                            );
                        }
                        let sub_spec = super::InlineRuby {
                            base_text: sub_base,
                            ruby_text: sub_ruby,
                            position: ruby.position,
                            align: ruby.align,
                            ruby_color: ruby.ruby_color,
                            ruby_paint: ruby.ruby_paint.clone(),
                        };
                        let sub_box = layout_horizontal_ruby(&sub_spec, span, fonts);
                        let sw = sub_box.width_pt;
                        push_pair(
                            &mut break_items,
                            &mut item_units,
                            BreakItem::r#box(sw),
                            Some(OptUnit::Ruby {
                                ruby: sub_box,
                                span,
                            }),
                        );
                    }
                    prev_text_meta = None;
                    last_was_box = true;
                    continue;
                }
            }
            let w = ruby_box.width_pt;
            push_pair(
                &mut break_items,
                &mut item_units,
                BreakItem::r#box(w),
                Some(OptUnit::Ruby {
                    ruby: ruby_box,
                    span,
                }),
            );
            prev_text_meta = None;
            last_was_box = true;
            continue;
        }
        if let Some(ref math_node) = span.inline_math {
            let env = crate::math::MathEnv {
                base_font_size_pt: span.font_size_pt.clamp(6.0, 48.0),
                display_style: false,
                script_level: 0,
                cramped: false,
                color: span.effective_paint(),
                font_family: span.font_family.clone(),
                variant: None,
                background: None,
            };
            let mut math = crate::math::layout_math(math_node, &env, fonts);
            if math.width_pt <= 0.0 && math.primitives.is_empty() {
                continue;
            }
            if math.width_pt > max_w && max_w > 12.0 {
                math.scale(max_w / math.width_pt);
            }
            if last_was_box {
                let em = span.font_size_pt.max(6.0);
                push_pair(
                    &mut break_items,
                    &mut item_units,
                    BreakItem::glue(0.0, em * 0.15, 0.0, GlueTier::Ideograph),
                    None,
                );
            }
            let w = math.width_pt;
            push_pair(
                &mut break_items,
                &mut item_units,
                BreakItem::r#box(w),
                Some(OptUnit::Math { math, span }),
            );
            prev_text_meta = None;
            last_was_box = true;
            continue;
        }

        // Group contiguous plain spans for cross-style UAX #14 segmentation.
        let mut text = collapse_whitespace(&span.text);
        let mut styles = vec![(text.len(), span)];
        while let Some(next) = iter.next_if(|s| {
            !s.preserve_whitespace && s.inline_math.is_none() && s.inline_ruby.is_none()
        }) {
            text.push_str(&collapse_whitespace(&next.text));
            styles.push((text.len(), next));
        }
        if text.is_empty() {
            continue;
        }

        let mut start = 0usize;
        let mut style_index = 0usize;
        for end in segmenter.segment_str(&text).skip(1) {
            let mut seg_pieces: Vec<(&str, &InlineSpan)> = Vec::new();
            while start < end {
                while styles[style_index].0 <= start {
                    style_index += 1;
                }
                let (limit, sp) = styles[style_index];
                let piece = &text[start..end.min(limit)];
                start = end.min(limit);
                if !piece.is_empty() {
                    seg_pieces.push((piece, sp));
                }
            }
            if seg_pieces.is_empty() {
                continue;
            }

            // Strip leading spaces if at start of paragraph or right after a glue.
            let mut had_trailing_space: Option<&InlineSpan> = None;
            let mut content_pieces: Vec<(&str, &InlineSpan)> = Vec::new();
            for (idx, &(mut piece, sp)) in seg_pieces.iter().enumerate() {
                if idx == 0 && !last_was_box {
                    piece = piece.trim_start_matches(' ');
                }
                if idx + 1 == seg_pieces.len() {
                    let trimmed = piece.trim_end_matches(' ');
                    if trimmed.len() < piece.len() {
                        had_trailing_space = Some(sp);
                    }
                    piece = trimmed;
                }
                if !piece.is_empty() {
                    content_pieces.push((piece, sp));
                }
            }

            // Split on manual soft hyphens (`&shy;` / U+00AD) and, under `hyphens: auto`,
            // automatic Liang hyphenation points inside `content_pieces`.
            const MAX_OPT_HYPHEN_BREAKS: usize = 64;
            let mut sub_words: Vec<(Vec<StyledPiece<'_, 'a>>, Option<&'a InlineSpan>)> = Vec::new();
            let mut cur_word: Vec<StyledPiece<'_, 'a>> = Vec::new();
            let mut saw_manual_shy = false;
            let mut shy_count = 0usize;
            for (piece, sp) in &content_pieces {
                let mut parts = piece.split(SOFT_HYPHEN).peekable();
                while let Some(part) = parts.next() {
                    if !part.is_empty() {
                        cur_word.push((part, sp));
                    }
                    if parts.peek().is_some() {
                        saw_manual_shy = true;
                        if policy.hyphens != crate::style::Hyphens::None
                            && !cur_word.is_empty()
                            && shy_count < MAX_OPT_HYPHEN_BREAKS
                        {
                            sub_words.push((std::mem::take(&mut cur_word), Some(sp)));
                            shy_count += 1;
                        }
                    }
                }
            }
            if policy.hyphens == crate::style::Hyphens::Auto
                && !saw_manual_shy
                && cur_word.len() == 1
            {
                let (word_str, sp) = cur_word[0];
                let breaks = crate::linebreak::hyphen::hyphenate_word(word_str);
                if !breaks.is_empty() {
                    cur_word.clear();
                    let mut prev = 0usize;
                    for bp in breaks.into_iter().take(MAX_OPT_HYPHEN_BREAKS) {
                        if bp > prev && bp < word_str.len() {
                            sub_words.push((vec![(&word_str[prev..bp], sp)], Some(sp)));
                            prev = bp;
                        }
                    }
                    if prev < word_str.len() {
                        sub_words.push((vec![(&word_str[prev..], sp)], None));
                    }
                }
            }
            if !cur_word.is_empty() {
                sub_words.push((cur_word, None));
            }

            for (word_idx, (word_pieces, shy_span)) in sub_words.into_iter().enumerate() {
                if !word_pieces.is_empty() {
                    let mut runs = Vec::new();
                    let mut box_w = 0.0_f32;
                    let mut first_ch: Option<char> = None;
                    let mut last_ch: Option<char> = None;
                    let mut word_fs = 10.0_f32;
                    for (piece, sp) in word_pieces {
                        word_fs = sp.font_size_pt;
                        if first_ch.is_none() {
                            first_ch = piece.chars().next();
                        }
                        if let Some(lc) = piece.chars().next_back() {
                            last_ch = Some(lc);
                        }
                        for (fid, part) in split_by_font(
                            piece,
                            sp.font_family.as_deref(),
                            sp.bold,
                            sp.italic,
                            sp.mono,
                            fonts,
                        ) {
                            box_w += measure_run_width(fid, part, sp, session);
                            runs.push((fid, part.to_owned(), sp));
                        }
                    }

                    if !runs.is_empty() {
                        let fc = first_ch.unwrap_or(' ');
                        let lc = last_ch.unwrap_or(fc);
                        // Insert inter-segment glue between consecutive non-space boxes
                        // (e.g. CJK ideographs, CJK-Latin autospace, or punctuation boundaries).
                        if word_idx == 0 && last_was_box {
                            let glue =
                                compute_cjk_boundary_glue(prev_text_meta, (fc, word_fs), policy);
                            push_pair(&mut break_items, &mut item_units, glue, None);
                        }
                        push_pair(
                            &mut break_items,
                            &mut item_units,
                            BreakItem::r#box(box_w),
                            Some(OptUnit::TextRuns { runs }),
                        );
                        prev_text_meta = Some((lc, word_fs));
                        last_was_box = true;
                    }
                }

                if let Some(sp) = shy_span {
                    let fid = fonts
                        .select_font_for_char_family(
                            '-',
                            sp.font_family.as_deref(),
                            sp.bold,
                            sp.italic,
                            sp.mono,
                        )
                        .unwrap_or(FontId(0));
                    let hyphen_w = measure_run_width(fid, "-", sp, session);
                    push_pair(
                        &mut break_items,
                        &mut item_units,
                        BreakItem::penalty(hyphen_w, 50, true),
                        Some(OptUnit::SoftHyphen {
                            font_id: fid,
                            span: sp,
                        }),
                    );
                    last_was_box = false;
                }
            }

            if let Some(sp) = had_trailing_space
                && last_was_box
            {
                let fid = fonts
                    .select_font_for_char_family(
                        ' ',
                        sp.font_family.as_deref(),
                        sp.bold,
                        sp.italic,
                        sp.mono,
                    )
                    .unwrap_or(FontId(0));
                let space_w = measure_run_width(fid, " ", sp, session).max(sp.font_size_pt * 0.22);
                push_pair(
                    &mut break_items,
                    &mut item_units,
                    BreakItem::glue(space_w, space_w * 0.5, space_w * 0.33, GlueTier::WordSpace),
                    Some(OptUnit::Space {
                        font_id: fid,
                        span: sp,
                    }),
                );
                prev_text_meta = None;
                last_was_box = false;
            }
            if break_items.len() > crate::linebreak::MAX_KP_ITEMS {
                return None;
            }
        }
    }

    if break_items.is_empty() {
        return Some(Vec::new());
    }

    // Remove any trailing discardable space before appending paragraph finishing items.
    while matches!(break_items.last(), Some(BreakItem::Glue { .. })) {
        break_items.pop();
        item_units.pop();
    }
    for bi in BreakItem::paragraph_end_items() {
        break_items.push(bi);
        item_units.push(None);
    }

    let params = if opts.align == TextAlign::Justify && policy.text_wrap == TextWrap::Pretty {
        BreakParams::default()
    } else {
        BreakParams::ragged()
    };

    let first_sp = pt_to_sp(first_max_w);
    let max_sp = pt_to_sp(max_w);
    let width_fn = |line_idx: usize| if line_idx == 0 { first_sp } else { max_sp };

    let solved = match policy.text_wrap {
        TextWrap::Balance => solve_balanced(&break_items, width_fn, &params)?,
        TextWrap::Pretty => solve_knuth_plass(&break_items, width_fn, &params)?,
        TextWrap::Wrap | TextWrap::NoWrap => return None,
    };

    // Reconstruct ShapedLines using PendingLine so coalescing, JLREQ spacing, ruby, math,
    // decorations, and alignment remain 100% consistent with the rest of the engine.
    let mut lines: Vec<ShapedLine> = Vec::with_capacity(solved.len());
    for (line_idx, sl) in solved.iter().enumerate() {
        let limit = if line_idx == 0 { first_max_w } else { max_w };
        let start_bracket_trim = if line_idx == 0 {
            first_start_bracket_trim
        } else {
            None
        };
        let mut pending = PendingLine::new(
            policy.line_break == LineBreak::Strict,
            policy.spacing_trim,
            policy.autospace,
            start_bracket_trim,
            limit,
        );
        for u_opt in item_units[sl.start..sl.end].iter_mut() {
            let Some(unit) = u_opt.take() else {
                continue;
            };
            match unit {
                OptUnit::TextRuns { runs } => {
                    for (fid, text, span) in runs {
                        if !text.is_empty() {
                            pending.push_run(
                                &text,
                                fid,
                                span,
                                session,
                                opts.line_height_override,
                                None,
                            );
                        }
                    }
                }
                OptUnit::Space { font_id, span } => {
                    if !pending.is_empty() {
                        pending.push_run(
                            " ",
                            font_id,
                            span,
                            session,
                            opts.line_height_override,
                            None,
                        );
                    }
                }
                OptUnit::SoftHyphen { .. } => {
                    // Internal soft hyphen not broken on: invisible.
                }
                OptUnit::Ruby { ruby, span } => {
                    if let Some(spacing) = &mut pending.spacing {
                        spacing.previous = Some((' ', 0.));
                    }
                    pending.push_ruby_box(ruby, span, opts.line_height_override, fonts);
                }
                OptUnit::Math { math, span } => {
                    if let Some(spacing) = &mut pending.spacing {
                        spacing.previous = Some((' ', 0.));
                    }
                    pending.push_math_box(math, span, opts.line_height_override);
                }
            }
        }
        // Emit visible hyphen if the chosen line break landed on a soft-hyphen penalty.
        if sl.ended_on_flagged_penalty
            && let Some(Some(OptUnit::SoftHyphen { font_id, span })) = item_units.get_mut(sl.end)
        {
            pending.push_run(
                "-",
                *font_id,
                span,
                session,
                opts.line_height_override,
                None,
            );
        }
        lines.push(pending.finish(true, session));
    }

    super::apply_horizontal_widow_chars(
        &mut lines,
        max_w,
        widow_chars,
        &[],
        policy.line_break,
        session,
    );

    super::finalize_horizontal_lines(
        &mut lines,
        max_w,
        indent,
        opts.align,
        opts.align_last,
        &[],
        policy.hanging_punctuation,
    );

    Some(lines)
}

fn compute_cjk_boundary_glue(
    prev: Option<(char, f32)>,
    next: (char, f32),
    policy: HorizontalTextPolicy,
) -> BreakItem {
    let (next_ch, next_fs) = next;
    let Some((prev_ch, prev_fs)) = prev else {
        return BreakItem::glue(0.0, next_fs * 0.15, 0.0, GlueTier::Ideograph);
    };
    let em = prev_fs.min(next_fs).max(6.0);
    let is_cjk = |c: char| classify_jlreq(c) == JlreqCharClass::FullwidthIdeograph;
    if policy.line_break == LineBreak::Strict
        && ((is_cjk(prev_ch) && policy.autospace.spaces_ideograph_and(next_ch))
            || (is_cjk(next_ch) && policy.autospace.spaces_ideograph_and(prev_ch)))
    {
        return BreakItem::glue(0.25 * em, 0.125 * em, 0.125 * em, GlueTier::Autospace);
    }
    if policy.spacing_trim != TextSpacingTrim::SpaceAll {
        let div_em = crate::ja::jlreq_divided_punct_after_em(prev_ch, next_ch);
        if div_em > 0.0 {
            return BreakItem::glue(div_em * em, 0.25 * em, 0.5 * em, GlueTier::Punctuation);
        }
        if vertical_yakumono_kerning_em(prev_ch, next_ch) < 0.0 {
            return BreakItem::glue(0.0, 0.25 * em, 0.0, GlueTier::Punctuation);
        }
        let (sa, sb) = crate::ja::jlreq_interior_shrink_em(prev_ch, next_ch);
        if sa + sb > 0.0 {
            return BreakItem::glue(
                0.0,
                0.25 * em,
                (sa + sb).min(0.5) * em,
                GlueTier::Punctuation,
            );
        }
    }
    // JLREQ §3.8 Tier 4: solid CJK inter-character gap (never shrinks, gentle stretch only).
    BreakItem::glue(0.0, 0.15 * em, 0.0, GlueTier::Ideograph)
}
