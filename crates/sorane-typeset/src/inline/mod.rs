// SPDX-License-Identifier: MIT OR Apache-2.0

//! Horizontal inline layout with UAX #14 line wrapping via `icu_segmenter`.

mod optimal;
mod pending_line;
mod ruby;
mod types;

use pending_line::{
    JapaneseSpacing, PendingLine, apply_letter_spacing, apply_line_alignment,
    resolve_last_line_align, word_spacing_delta,
};
pub use types::{HorizontalTextPolicy, InlineLayoutOptions, InlineSpan, PositionedRun, ShapedLine};

use icu_segmenter::LineSegmenter;

pub use crate::css::color::{ColorRgba, PaintColor, parse_css_color, parse_css_paint_color};
pub use ruby::{
    HorizontalEmphasisMark, HorizontalRubyBox, HorizontalRubyRun, HorizontalWarichuBox, InlineRuby,
    InlineWarichu, layout_horizontal_double_ruby, layout_horizontal_ruby,
    layout_horizontal_warichu, split_group_ruby_graphemes,
};

use crate::{
    font::{FontBundle, FontId},
    style::{
        Direction, FontOpticalSizing, HangingPunctuation, Hyphens, LineBreak,
        ParagraphStartBracket, TextAlign, TextAlignLast, TextDecorationStyle,
        TextUnderlinePosition, TextWrap, UnicodeBidi,
    },
};

/// Collapse runs of ASCII whitespace to a single space when `!preserve_whitespace`.
fn collapse_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    collapse_whitespace_into(raw, &mut out);
    out
}

/// Append `raw` into `out` collapsing consecutive ASCII whitespace runs to a single space.
fn collapse_whitespace_into(raw: &str, out: &mut String) {
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_ascii_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
}

/// Return a cached `icu_segmenter` line segmenter for `line_break`, avoiding per-paragraph setup.
fn line_segmenter_for(
    line_break: LineBreak,
) -> &'static icu_segmenter::LineSegmenterBorrowed<'static> {
    use icu_segmenter::options::{LineBreakOptions, LineBreakStrictness};
    use std::sync::OnceLock;

    static STRICT: OnceLock<icu_segmenter::LineSegmenterBorrowed<'static>> = OnceLock::new();
    static NORMAL: OnceLock<icu_segmenter::LineSegmenterBorrowed<'static>> = OnceLock::new();
    static LOOSE: OnceLock<icu_segmenter::LineSegmenterBorrowed<'static>> = OnceLock::new();
    static ANYWHERE: OnceLock<icu_segmenter::LineSegmenterBorrowed<'static>> = OnceLock::new();

    let (cell, strictness) = match line_break {
        LineBreak::Anywhere => (&ANYWHERE, LineBreakStrictness::Anywhere),
        LineBreak::Normal => (&NORMAL, LineBreakStrictness::Normal),
        LineBreak::Loose => (&LOOSE, LineBreakStrictness::Loose),
        LineBreak::Auto | LineBreak::Strict => (&STRICT, LineBreakStrictness::Strict),
    };
    cell.get_or_init(|| {
        let mut options = LineBreakOptions::default();
        options.strictness = Some(strictness);
        #[cfg(feature = "sea-line-break")]
        {
            LineSegmenter::new_auto(options)
        }
        #[cfg(not(feature = "sea-line-break"))]
        {
            LineSegmenter::new_for_non_complex_scripts(options)
        }
    })
}

/// Split `text` into font-homogeneous slices using [`FontBundle::select_font_for_cluster_family`],
/// keeping IVS variation-selector clusters intact.
fn split_by_font<'a>(
    text: &'a str,
    font_family: Option<&str>,
    bold: bool,
    italic: bool,
    mono: bool,
    fonts: &FontBundle,
) -> Vec<(FontId, &'a str)> {
    let mut out = Vec::new();
    split_by_font_into(text, font_family, bold, italic, mono, fonts, &mut out);
    out
}

/// Split `text` into font-homogeneous slices, reusing caller-owned buffer `out`.
fn split_by_font_into<'a>(
    text: &'a str,
    font_family: Option<&str>,
    bold: bool,
    italic: bool,
    mono: bool,
    fonts: &FontBundle,
    out: &mut Vec<(FontId, &'a str)>,
) {
    out.clear();
    if text.is_empty() {
        return;
    }
    if text.is_ascii() {
        if let Some(fid) = fonts.select_font_for_ascii_slice(text, font_family, bold, italic, mono)
        {
            out.push((fid, text));
            return;
        }
        let families = font_family
            .map(crate::font::parse_font_family_list)
            .unwrap_or_default();
        let bytes = text.as_bytes();
        let Some(mut cur_font) = fonts.select_font_for_cluster_parsed_families(
            bytes[0] as char,
            None,
            &families,
            bold,
            italic,
            mono,
        ) else {
            return;
        };
        let mut start = 0usize;
        for (idx, &byte) in bytes.iter().enumerate().skip(1) {
            let next_font = fonts
                .select_font_for_cluster_parsed_families(
                    byte as char,
                    None,
                    &families,
                    bold,
                    italic,
                    mono,
                )
                .unwrap_or(cur_font);
            if next_font != cur_font {
                out.push((cur_font, &text[start..idx]));
                cur_font = next_font;
                start = idx;
            }
        }
        out.push((cur_font, &text[start..]));
        return;
    }

    let clusters = crate::ja::iter_ivs_clusters(text);
    let Some(first) = clusters.first() else {
        return;
    };
    let families = font_family
        .map(crate::font::parse_font_family_list)
        .unwrap_or_default();
    let Some(mut cur_font) = fonts.select_font_for_cluster_parsed_families(
        first.base,
        first.selector,
        &families,
        bold,
        italic,
        mono,
    ) else {
        return;
    };
    let mut start = first.byte_start;
    for c in &clusters[1..] {
        let next_font = fonts
            .select_font_for_cluster_parsed_families(
                c.base, c.selector, &families, bold, italic, mono,
            )
            .unwrap_or(cur_font);
        if next_font != cur_font {
            out.push((cur_font, &text[start..c.byte_start]));
            cur_font = next_font;
            start = c.byte_start;
        }
    }
    out.push((cur_font, &text[start..]));
}

fn normalize_leader_unit(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "." | "dotted" => ". ",
        "solid" => "_",
        "space" => " ",
        _ => raw,
    }
}

pub(crate) fn truncate_str_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    if end == 0 {
        s.char_indices()
            .next()
            .map_or("", |(_, ch)| &s[..ch.len_utf8()])
    } else {
        &s[..end]
    }
}

fn layout_leader_spans(
    left_spans: &[InlineSpan],
    leader_span: &InlineSpan,
    right_spans: &[InlineSpan],
    max_w: f32,
    line_height_override: Option<f32>,
    fonts: &FontBundle,
) -> Vec<ShapedLine> {
    let mut left_lines = layout_inline_spans(
        left_spans,
        max_w,
        TextAlign::Left,
        line_height_override,
        fonts,
    );
    let filtered_right: Vec<InlineSpan> = right_spans
        .iter()
        .filter(|s| s.leader_pattern.is_none())
        .cloned()
        .collect();
    let right_lines = layout_inline_spans(
        &filtered_right,
        max_w,
        TextAlign::Left,
        line_height_override,
        fonts,
    );
    let Some(mut right_line) = right_lines.into_iter().next() else {
        return left_lines;
    };
    let right_w = right_line.inline_size_pt;

    if left_lines.is_empty() {
        left_lines.push(ShapedLine {
            runs: Vec::new(),
            inline_size_pt: 0.0,
            ascent_pt: right_line.ascent_pt,
            descent_pt: right_line.descent_pt,
            line_height_pt: right_line.line_height_pt,
            footnote_calls: Vec::new(),
        });
    }

    let gap = max_w - left_lines.last().map_or(0.0, |l| l.inline_size_pt) - right_w;
    if gap < 10.0 {
        left_lines.push(ShapedLine {
            runs: Vec::new(),
            inline_size_pt: 0.0,
            ascent_pt: right_line.ascent_pt,
            descent_pt: right_line.descent_pt,
            line_height_pt: right_line.line_height_pt,
            footnote_calls: Vec::new(),
        });
    }

    let Some(last) = left_lines.last_mut() else {
        return left_lines;
    };
    let pad = 4.0_f32;
    let avail_leader = (max_w - last.inline_size_pt - right_w - pad * 2.0).max(0.0);

    let raw_unit = normalize_leader_unit(leader_span.leader_pattern.as_deref().unwrap_or("."));
    let unit = truncate_str_bytes(raw_unit, 64);
    let unit = if unit.is_empty() { "." } else { unit };
    let leader_font = unit
        .chars()
        .next()
        .and_then(|ch| fonts.select_font_for_char(ch, false, false))
        .unwrap_or(FontId(0));
    let unit_w = fonts
        .shape_run(leader_font, unit, leader_span.font_size_pt)
        .advance_pt
        .max(1.0);
    let max_repeats = (8192usize / unit.len().max(1)).clamp(1, 4096);
    let repeat_count = if avail_leader.is_finite() && avail_leader > 0.0 {
        ((avail_leader / unit_w).floor() as usize).min(max_repeats)
    } else {
        0
    };
    if repeat_count > 0 {
        let leader_str = unit.repeat(repeat_count);
        let shaped = fonts.shape_run(leader_font, &leader_str, leader_span.font_size_pt);
        let leader_x = (max_w - right_w - pad - shaped.advance_pt).max(last.inline_size_pt + pad);
        last.runs.push(PositionedRun {
            font_id: leader_font,
            font_size_pt: leader_span.font_size_pt,
            font_features: leader_span.font_features.clone(),
            font_variations: Vec::new(),
            bidi_level: 0,
            lang: None,
            color: leader_span.color,
            paint: leader_span.paint.clone(),
            text: leader_str,
            glyphs: shaped.glyphs,
            inline_offset_pt: leader_x,
            advance_pt: shaped.advance_pt,
            baseline_shift_pt: 0.0,
            href: None,
            underline: false,
            line_through: false,
            underline_offset_pt: None,
            decoration_thickness_pt: None,
            decoration_style: TextDecorationStyle::Solid,
            decoration_color: None,
            underline_position: TextUnderlinePosition::Auto,
            inline_bg: None,
            inline_border: None,
            letter_spacing_pt: 0.0,
            word_spacing_pt: 0.0,
            inline_math: None,
            inline_ruby: None,
            inline_warichu: None,
            emphasis_mark: None,
            overprint: leader_span.overprint,
            processing_step: leader_span.processing_step.clone(),
            text_shadow: None,
        });
    }

    let shift_x = (max_w - right_w).max(0.0);
    for run in &mut right_line.runs {
        run.inline_offset_pt += shift_x;
    }
    last.runs.extend(right_line.runs);
    for fc in right_line.footnote_calls {
        if !last.footnote_calls.contains(&fc) {
            last.footnote_calls.push(fc);
        }
    }
    last.inline_size_pt = max_w;
    last.ascent_pt = last.ascent_pt.max(right_line.ascent_pt);
    last.descent_pt = last.descent_pt.max(right_line.descent_pt);
    last.line_height_pt = last.line_height_pt.max(right_line.line_height_pt);
    left_lines
}

/// Lay out a sequence of horizontal [`InlineSpan`] items within `max_inline_pt`.
pub fn layout_inline_spans(
    spans: &[InlineSpan],
    max_inline_pt: f32,
    align: TextAlign,
    line_height_override: Option<f32>,
    fonts: &FontBundle,
) -> Vec<ShapedLine> {
    layout_inline_spans_with_last(
        spans,
        max_inline_pt,
        align,
        TextAlignLast::Auto,
        line_height_override,
        fonts,
    )
}

fn preprocess_bidi_spans(
    spans: &[InlineSpan],
    policy: HorizontalTextPolicy,
) -> (bool, Option<Vec<InlineSpan>>) {
    let base_rtl = if policy.unicode_bidi == UnicodeBidi::Plaintext {
        spans
            .iter()
            .find_map(|s| crate::bidi::detect_first_strong_rtl(&s.text))
            .unwrap_or(policy.direction == Direction::Rtl)
    } else {
        policy.direction == Direction::Rtl
    };
    let needs_bidi = base_rtl
        || matches!(
            policy.unicode_bidi,
            UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride
        )
        || spans.iter().any(|s| {
            s.direction == Direction::Rtl
                || matches!(
                    s.unicode_bidi,
                    UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride
                )
                || crate::bidi::contains_rtl_char(&s.text)
        });
    if !needs_bidi {
        return (false, None);
    }
    let mut out = Vec::with_capacity(spans.len());
    for sp in spans {
        if sp.inline_math.is_some()
            || sp.inline_ruby.is_some()
            || sp.inline_warichu.is_some()
            || sp.leader_pattern.is_some()
            || sp.text.is_empty()
        {
            let mut copy = sp.clone();
            copy.bidi_level = if base_rtl { 1 } else { 0 };
            out.push(copy);
            continue;
        }
        let span_rtl = match sp.unicode_bidi {
            UnicodeBidi::Plaintext => crate::bidi::detect_first_strong_rtl(&sp.text)
                .unwrap_or(sp.direction == Direction::Rtl),
            UnicodeBidi::Embed
            | UnicodeBidi::Isolate
            | UnicodeBidi::BidiOverride
            | UnicodeBidi::IsolateOverride => sp.direction == Direction::Rtl,
            UnicodeBidi::Normal => base_rtl || sp.direction == Direction::Rtl,
        };
        let override_rtl = match sp.unicode_bidi {
            UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride => {
                Some(sp.direction == Direction::Rtl)
            }
            _ if matches!(
                policy.unicode_bidi,
                UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride
            ) =>
            {
                Some(policy.direction == Direction::Rtl)
            }
            _ => None,
        };
        let runs = crate::bidi::split_bidi_runs(&sp.text, span_rtl, override_rtl);
        let mut first = true;
        for (sub, lvl) in runs {
            let mut sub_span = sp.clone();
            if !first {
                sub_span.footnote_call = None;
            }
            first = false;
            sub_span.bidi_level = lvl;
            sub_span.text = if lvl % 2 == 1 {
                crate::bidi::apply_bidi_mirroring(sub)
            } else {
                sub.to_owned()
            };
            out.push(sub_span);
        }
    }
    (base_rtl, Some(out))
}

/// Lay out horizontal [`InlineSpan`] items with explicit `text-align-last` control for justification.
pub fn layout_inline_spans_with_last(
    spans: &[InlineSpan],
    max_inline_pt: f32,
    align: TextAlign,
    align_last: TextAlignLast,
    line_height_override: Option<f32>,
    fonts: &FontBundle,
) -> Vec<ShapedLine> {
    layout_inline_spans_with_options(
        spans,
        max_inline_pt,
        InlineLayoutOptions {
            align,
            align_last,
            line_height_override,
            first_line_indent_pt: 0.0,
        },
        fonts,
    )
}

/// Lay out horizontal [`InlineSpan`] items with full alignment, line-height, and first-line indent options.
pub fn layout_inline_spans_with_options(
    spans: &[InlineSpan],
    max_inline_pt: f32,
    opts: InlineLayoutOptions,
    fonts: &FontBundle,
) -> Vec<ShapedLine> {
    layout_inline_spans_with_break(spans, max_inline_pt, opts, LineBreak::Auto, fonts)
}

/// Lay out styled text with CSS line breaking across inline style boundaries.
pub fn layout_inline_spans_with_break(
    spans: &[InlineSpan],
    max_inline_pt: f32,
    opts: InlineLayoutOptions,
    line_break: LineBreak,
    fonts: &FontBundle,
) -> Vec<ShapedLine> {
    layout_inline_spans_with_policy(
        spans,
        max_inline_pt,
        opts,
        HorizontalTextPolicy {
            line_break,
            ..HorizontalTextPolicy::default()
        },
        fonts,
    )
}

/// Lay out styled horizontal text with full CSS Text 4 policy (`line-break`, `text-spacing-trim`,
/// `text-autospace`, and `text-wrap`).
pub fn layout_inline_spans_with_policy(
    spans: &[InlineSpan],
    max_inline_pt: f32,
    opts: InlineLayoutOptions,
    policy: HorizontalTextPolicy,
    fonts: &FontBundle,
) -> Vec<ShapedLine> {
    let mut session = fonts.shaping_session();
    layout_inline_spans_with_policy_session(spans, max_inline_pt, opts, policy, &mut session)
}

/// Like [`layout_inline_spans_with_policy`], reusing a caller-owned [`crate::font::ShapingSession`]
/// so `harfrust::ShaperFont` handles are parsed once across an entire document.
pub(crate) fn layout_inline_spans_with_policy_session(
    spans: &[InlineSpan],
    max_inline_pt: f32,
    opts: InlineLayoutOptions,
    policy: HorizontalTextPolicy,
    session: &mut crate::font::ShapingSession<'_>,
) -> Vec<ShapedLine> {
    layout_inline_spans_with_widow_session(spans, max_inline_pt, opts, policy, 0, session)
}

/// Like [`layout_inline_spans_with_policy_session`], additionally enforcing paragraph final-line
/// minimum character count (`-sorane-widow-chars: 2..=6`) to prevent single-character widows (段落ち).
pub(crate) fn layout_inline_spans_with_widow_session(
    spans: &[InlineSpan],
    max_inline_pt: f32,
    opts: InlineLayoutOptions,
    policy: HorizontalTextPolicy,
    widow_chars: u8,
    session: &mut crate::font::ShapingSession<'_>,
) -> Vec<ShapedLine> {
    let fonts = session.bundle();
    let line_break = policy.line_break;
    if fonts.is_empty() || spans.is_empty() {
        return Vec::new();
    }
    let (base_rtl, bidi_owned) = preprocess_bidi_spans(spans, policy);
    let spans: &[InlineSpan] = bidi_owned.as_deref().unwrap_or(spans);
    let max_w = max_inline_pt.max(12.0);
    let starts_with_open_bracket = spans
        .iter()
        .find_map(|s| {
            if s.inline_math.is_some() || s.inline_ruby.is_some() || s.inline_warichu.is_some() {
                return Some(false);
            }
            let t = if s.preserve_whitespace {
                s.text.as_str()
            } else {
                s.text.trim_start_matches(|c: char| c.is_ascii_whitespace())
            };
            t.chars().next().map(crate::ja::is_jlreq_opening_bracket)
        })
        .unwrap_or(false);
    let raw_indent = opts.first_line_indent_pt.clamp(-max_w, max_w * 0.5);
    let (indent, first_start_bracket_trim) = if starts_with_open_bracket {
        match policy.paragraph_start_bracket {
            ParagraphStartBracket::Auto => (raw_indent, None),
            ParagraphStartBracket::Flush => (0.0, Some(true)),
            ParagraphStartBracket::HalfWidth => (raw_indent, Some(true)),
            ParagraphStartBracket::FullWidth => (raw_indent, Some(false)),
        }
    } else {
        (raw_indent, None)
    };
    let first_max_w = (max_w - indent).max(12.0);
    let align = if base_rtl {
        match opts.align {
            TextAlign::Start => TextAlign::Right,
            TextAlign::End => TextAlign::Left,
            other => other,
        }
    } else {
        opts.align
    };
    let align_last = opts.align_last;
    let line_height_override = opts.line_height_override;
    let eff_opts = InlineLayoutOptions { align, ..opts };

    if let Some(leader_idx) = spans.iter().position(|s| s.leader_pattern.is_some()) {
        return layout_leader_spans(
            &spans[..leader_idx],
            &spans[leader_idx],
            &spans[leader_idx + 1..],
            max_w,
            line_height_override,
            fonts,
        );
    }
    let segmenter = line_segmenter_for(line_break);

    if matches!(policy.text_wrap, TextWrap::Pretty | TextWrap::Balance)
        && let Some(opt_lines) = optimal::try_layout_horizontal_optimal(
            spans,
            max_w,
            first_max_w,
            indent,
            first_start_bracket_trim,
            eff_opts,
            policy,
            widow_chars,
            segmenter,
            session,
        )
    {
        return opt_lines;
    }

    let eff_first_w = if policy.text_wrap == TextWrap::NoWrap {
        f32::INFINITY
    } else {
        first_max_w
    };
    let eff_max_w = if policy.text_wrap == TextWrap::NoWrap {
        f32::INFINITY
    } else {
        max_w
    };
    let mut lines = Vec::new();
    let mut forced_break_indices = Vec::new();
    let mut cur = PendingLine::new(
        line_break == LineBreak::Strict,
        policy.spacing_trim,
        policy.autospace,
        first_start_bracket_trim,
        eff_first_w,
    );

    let flush_line = |cur: &mut PendingLine,
                      lines: &mut Vec<ShapedLine>,
                      forced: &mut Vec<usize>,
                      trim_end: bool,
                      is_hard_break: bool,
                      session: &mut crate::font::ShapingSession<'_>| {
        if !cur.is_empty() {
            let next = cur.next_line(eff_max_w);
            let finished = std::mem::replace(cur, next);
            if is_hard_break {
                forced.push(lines.len());
            }
            lines.push(finished.finish(trim_end, session));
        }
    };

    let mut iter = spans.iter().peekable();
    while let Some(span) = iter.next() {
        if let Some(ref ruby) = span.inline_ruby {
            let ruby_box = if let Some(ref secondary) = span.secondary_ruby {
                layout_horizontal_double_ruby(ruby, secondary, span, fonts)
            } else {
                layout_horizontal_ruby(ruby, span, fonts)
            };
            if ruby_box.width_pt <= 0.0 && ruby_box.base_runs.is_empty() {
                continue;
            }
            let cur_max_w = if lines.is_empty() {
                eff_first_w
            } else {
                eff_max_w
            };
            // JLREQ §3.3.5: split overflowing multi-character group/jukugo ruby across line breaks
            // at grapheme boundaries instead of pushing the entire long ruby or overflowing.
            if cur.cursor_x + ruby_box.width_pt > cur_max_w && span.secondary_ruby.is_none() {
                let parts = split_group_ruby_graphemes(&ruby.base_text, &ruby.ruby_text);
                if parts.len() >= 2 {
                    for (sub_base, sub_ruby) in parts {
                        let sub_spec = InlineRuby {
                            base_text: sub_base,
                            ruby_text: sub_ruby,
                            position: ruby.position,
                            align: ruby.align,
                            ruby_color: ruby.ruby_color,
                            ruby_paint: ruby.ruby_paint.clone(),
                        };
                        let sub_box = layout_horizontal_ruby(&sub_spec, span, fonts);
                        let lim = if lines.is_empty() {
                            eff_first_w
                        } else {
                            eff_max_w
                        };
                        if !cur.is_empty() && cur.cursor_x + sub_box.width_pt > lim {
                            flush_line(
                                &mut cur,
                                &mut lines,
                                &mut forced_break_indices,
                                true,
                                false,
                                session,
                            );
                        }
                        if let Some(spacing) = &mut cur.spacing {
                            spacing.previous = Some((' ', 0.));
                        }
                        cur.push_ruby_box(sub_box, span, line_height_override, fonts);
                    }
                    continue;
                }
            }
            if !cur.is_empty() && cur.cursor_x + ruby_box.width_pt > cur_max_w {
                flush_line(
                    &mut cur,
                    &mut lines,
                    &mut forced_break_indices,
                    true,
                    false,
                    session,
                );
            }
            if let Some(spacing) = &mut cur.spacing {
                spacing.previous = Some((' ', 0.));
            }
            cur.push_ruby_box(ruby_box, span, line_height_override, fonts);
            continue;
        }
        if let Some(ref warichu) = span.inline_warichu {
            let cur_max_w = if lines.is_empty() {
                eff_first_w
            } else {
                eff_max_w
            };
            let sub_fs = (span.font_size_pt.max(4.0) * 0.5).max(4.5);
            let rem_w = (cur_max_w - cur.cursor_x).max(0.0);
            let first_w = if !cur.is_empty() && rem_w >= sub_fs * 2.0 {
                rem_w
            } else {
                cur_max_w
            };
            let boxes = ruby::layout_horizontal_warichu_with_first_w(
                warichu, span, first_w, eff_max_w, fonts,
            );
            for wbox in boxes {
                if wbox.width_pt <= 0.0 && wbox.top_runs.is_empty() && wbox.bottom_runs.is_empty() {
                    continue;
                }
                let lim = if lines.is_empty() {
                    eff_first_w
                } else {
                    eff_max_w
                };
                if !cur.is_empty() && cur.cursor_x + wbox.width_pt > lim {
                    flush_line(
                        &mut cur,
                        &mut lines,
                        &mut forced_break_indices,
                        true,
                        false,
                        session,
                    );
                }
                if let Some(spacing) = &mut cur.spacing {
                    spacing.previous = Some((' ', 0.));
                }
                cur.push_warichu_box(wbox, span, line_height_override);
            }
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
            let cur_max_w = if lines.is_empty() {
                eff_first_w
            } else {
                eff_max_w
            };
            if !cur.is_empty() && cur.cursor_x + math.width_pt > cur_max_w {
                flush_line(
                    &mut cur,
                    &mut lines,
                    &mut forced_break_indices,
                    true,
                    false,
                    session,
                );
            }
            let avail = if lines.is_empty() { first_max_w } else { max_w };
            if math.width_pt > avail && avail > 12.0 {
                math.scale(avail / math.width_pt);
            }
            if let Some(spacing) = &mut cur.spacing {
                spacing.previous = Some((' ', 0.));
            }
            cur.push_math_box(math, span, line_height_override);
            continue;
        }
        if span.preserve_whitespace {
            let mut segments = span.text.split('\n').peekable();
            while let Some(seg) = segments.next() {
                if !seg.is_empty() {
                    place_text_chunk(
                        seg,
                        &[(seg.len(), span)],
                        eff_max_w,
                        eff_first_w,
                        line_height_override,
                        session,
                        segmenter,
                        &mut cur,
                        &mut lines,
                        true,
                        Hyphens::None,
                        HangingPunctuation::None,
                        line_break,
                    );
                }
                if segments.peek().is_some() {
                    if cur.is_empty() {
                        let fid = fonts
                            .select_font_for_char_family(
                                ' ',
                                span.font_family.as_deref(),
                                span.bold,
                                span.italic,
                                span.mono,
                            )
                            .unwrap_or(FontId(0));
                        let m = fonts.metrics(fid, span.font_size_pt);
                        let lh = line_height_override
                            .map(|mult| span.font_size_pt * mult)
                            .unwrap_or(m.line_height_pt);
                        forced_break_indices.push(lines.len());
                        lines.push(ShapedLine {
                            runs: Vec::new(),
                            inline_size_pt: 0.0,
                            ascent_pt: m.ascent_pt,
                            descent_pt: m.descent_pt,
                            line_height_pt: lh,
                            footnote_calls: Vec::new(),
                        });
                    } else {
                        flush_line(
                            &mut cur,
                            &mut lines,
                            &mut forced_break_indices,
                            false,
                            true,
                            session,
                        );
                    }
                }
            }
        } else if span.no_wrap {
            let text = collapse_whitespace(&span.text);
            if !text.is_empty() {
                let mut total_w = 0.0_f32;
                let mut parts: Vec<(FontId, String)> = Vec::new();
                for ch in text.chars() {
                    let fid = fonts
                        .select_font_for_char_family(
                            ch,
                            span.font_family.as_deref(),
                            span.bold,
                            span.italic,
                            span.mono,
                        )
                        .unwrap_or(FontId(0));
                    let mut buf = [0u8; 4];
                    let s = ch.encode_utf8(&mut buf);
                    let eff_fs = fonts.effective_font_size(fid, span.font_size_pt);
                    total_w += session.measure_run_advance_full(
                        fid,
                        s,
                        eff_fs,
                        false,
                        &[],
                        &[],
                        span.lang.as_deref(),
                        0.0,
                    );
                    if let Some((last_fid, last_s)) = parts.last_mut()
                        && *last_fid == fid
                    {
                        last_s.push(ch);
                    } else {
                        parts.push((fid, ch.to_string()));
                    }
                }
                let cur_max_w = if lines.is_empty() {
                    eff_first_w
                } else {
                    eff_max_w
                };
                if !cur.is_empty() && cur.cursor_x + total_w > cur_max_w + 0.001 {
                    flush_line(
                        &mut cur,
                        &mut lines,
                        &mut forced_break_indices,
                        true,
                        false,
                        session,
                    );
                }
                for (fid, part) in parts {
                    if !part.is_empty() {
                        cur.push_run(&part, fid, span, session, line_height_override, None);
                    }
                }
            }
        } else {
            // Shape with each original style, but find soft breaks on the whole
            // text. In particular an amendment underline must not strand a 。.
            let mut text = collapse_whitespace(&span.text);
            let mut styles = vec![(text.len(), span)];
            while let Some(next) = iter.next_if(|s| {
                !s.preserve_whitespace
                    && !s.no_wrap
                    && s.inline_math.is_none()
                    && s.inline_ruby.is_none()
                    && s.inline_warichu.is_none()
            }) {
                collapse_whitespace_into(&next.text, &mut text);
                styles.push((text.len(), next));
            }
            if !text.is_empty() {
                place_text_chunk(
                    &text,
                    &styles,
                    eff_max_w,
                    eff_first_w,
                    line_height_override,
                    session,
                    segmenter,
                    &mut cur,
                    &mut lines,
                    false,
                    policy.hyphens,
                    policy.hanging_punctuation,
                    line_break,
                );
            }
        }
    }

    flush_line(
        &mut cur,
        &mut lines,
        &mut forced_break_indices,
        true,
        true,
        session,
    );

    apply_horizontal_widow_chars(
        &mut lines,
        max_w,
        widow_chars,
        &forced_break_indices,
        line_break,
        session,
    );

    finalize_horizontal_lines(
        &mut lines,
        max_w,
        indent,
        align,
        align_last,
        &forced_break_indices,
        policy.hanging_punctuation,
    );
    lines
}

fn is_widow_trailing_punct(ch: char) -> bool {
    matches!(
        crate::ja::classify_jlreq_detailed(ch),
        crate::ja::JlreqDetailedClass::Period
            | crate::ja::JlreqDetailedClass::Comma
            | crate::ja::JlreqDetailedClass::ClosingBracket
    ) || matches!(ch, '.' | ',' | ')' | ']' | '}' | '’' | '”' | '"' | '\'')
}

fn count_horizontal_content_chars(runs: &[PositionedRun]) -> usize {
    let mut chars: Vec<char> = Vec::new();
    for r in runs {
        if r.inline_math.is_some() || r.inline_ruby.is_some() || r.inline_warichu.is_some() {
            chars.push('漢');
            continue;
        }
        for ch in r.text.chars() {
            if !ch.is_whitespace() {
                chars.push(ch);
            }
        }
    }
    while chars.last().is_some_and(|&c| is_widow_trailing_punct(c)) {
        chars.pop();
    }
    chars.len()
}

/// Prevent paragraph final-line orphan characters (`-sorane-widow-chars: 2..=6`, 段落ち防止)
/// by pulling trailing cluster(s) from the penultimate line onto the final line when safe.
pub(super) fn apply_horizontal_widow_chars(
    lines: &mut [ShapedLine],
    max_w: f32,
    widow_chars: u8,
    forced_break_indices: &[usize],
    line_break: LineBreak,
    session: &mut crate::font::ShapingSession<'_>,
) {
    if widow_chars < 2 || lines.len() < 2 {
        return;
    }
    let last_idx = lines.len() - 1;
    let penult_idx = last_idx - 1;
    if forced_break_indices.contains(&penult_idx) {
        return;
    }
    let last_content = count_horizontal_content_chars(&lines[last_idx].runs);
    let min_chars = widow_chars as usize;
    if last_content == 0 || last_content >= min_chars {
        return;
    }
    let penult_content = count_horizontal_content_chars(&lines[penult_idx].runs);
    let need = min_chars - last_content;
    if penult_content < min_chars + need {
        return;
    }

    // Only pull from a plain trailing text run on the penultimate line.
    let Some(last_run_idx) = lines[penult_idx]
        .runs
        .iter()
        .rposition(|r| !r.text.is_empty())
    else {
        return;
    };
    let penult_run = &lines[penult_idx].runs[last_run_idx];
    if penult_run.inline_math.is_some()
        || penult_run.inline_ruby.is_some()
        || penult_run.inline_warichu.is_some()
        || penult_run.bidi_level % 2 == 1
    {
        return;
    }
    let clusters = crate::ja::iter_ivs_clusters(&penult_run.text);
    if clusters.len() <= need {
        return;
    }

    // Walk backwards to find a legal split index contributing at least `need` non-whitespace chars.
    let mut split_ci = None;
    let mut moved_non_ws = 0usize;
    for ci in (1..clusters.len()).rev() {
        let ch = clusters[ci].base;
        if !ch.is_whitespace() && !is_widow_trailing_punct(ch) {
            moved_non_ws += 1;
        }
        if moved_non_ws < need {
            continue;
        }
        let prev_ch = clusters[ci - 1].base;
        // Avoid breaking inside an ASCII word or violating kinsoku rules.
        if prev_ch.is_ascii_alphanumeric() && ch.is_ascii_alphanumeric() {
            continue;
        }
        if line_break != LineBreak::Anywhere
            && (crate::ja::is_kinsoku_no_start(ch, line_break)
                || crate::ja::is_kinsoku_no_end(prev_ch)
                || crate::ja::is_inseparable_pair(prev_ch, ch))
        {
            continue;
        }
        split_ci = Some(ci);
        break;
    }
    let Some(ci) = split_ci else {
        return;
    };
    let split_byte = clusters[ci].byte_start;
    let kept_text = penult_run.text[..split_byte]
        .trim_end_matches(' ')
        .to_owned();
    let moved_text = penult_run.text[split_byte..]
        .trim_start_matches(' ')
        .to_owned();
    if kept_text.is_empty() || moved_text.is_empty() {
        return;
    }

    let moved_shaped = session.shape_run_full(
        penult_run.font_id,
        &moved_text,
        penult_run.font_size_pt,
        false,
        &penult_run.font_features,
        &penult_run.font_variations,
        penult_run.lang.as_deref(),
    );
    let moved_adv = moved_shaped.advance_pt;
    if lines[last_idx].inline_size_pt + moved_adv > max_w + 0.5 {
        return;
    }
    let kept_shaped = session.shape_run_full(
        penult_run.font_id,
        &kept_text,
        penult_run.font_size_pt,
        false,
        &penult_run.font_features,
        &penult_run.font_variations,
        penult_run.lang.as_deref(),
    );

    let mut moved_run = penult_run.clone();
    moved_run.text = moved_text;
    moved_run.glyphs = moved_shaped.glyphs;
    moved_run.advance_pt = moved_adv;
    moved_run.inline_offset_pt = 0.0;

    // Update penultimate line's trailing run and inline_size_pt.
    let old_adv = lines[penult_idx].runs[last_run_idx].advance_pt;
    let penult_mut = &mut lines[penult_idx].runs[last_run_idx];
    penult_mut.text = kept_text;
    penult_mut.glyphs = kept_shaped.glyphs;
    penult_mut.advance_pt = kept_shaped.advance_pt;
    let shrink = (old_adv - kept_shaped.advance_pt).max(0.0);
    lines[penult_idx].inline_size_pt = (lines[penult_idx].inline_size_pt - shrink).max(0.0);

    // Prepend moved_run to final line and shift existing final-line runs right.
    let last_line = &mut lines[last_idx];
    for r in &mut last_line.runs {
        r.inline_offset_pt += moved_adv;
    }
    last_line.runs.insert(0, moved_run);
    last_line.inline_size_pt += moved_adv;
}

/// Apply line alignment, first-line indentation, and horizontal optical margin protrusion
/// (`hanging-punctuation: first | allow-end | force-end | last`) across finalized lines.
pub(super) fn finalize_horizontal_lines(
    lines: &mut [ShapedLine],
    max_w: f32,
    indent: f32,
    align: TextAlign,
    align_last: TextAlignLast,
    forced_break_indices: &[usize],
    hanging: HangingPunctuation,
) {
    let last_idx = lines.len().saturating_sub(1);
    for (idx, line) in lines.iter_mut().enumerate() {
        let is_last = idx == last_idx || forced_break_indices.binary_search(&idx).is_ok();
        let is_para_start = idx == 0
            || forced_break_indices
                .binary_search(&idx.saturating_sub(1))
                .is_ok();
        let eff_align = if is_last {
            resolve_last_line_align(align, align_last)
        } else {
            align
        };
        let force_justify = is_last && align_last == TextAlignLast::Justify;
        let line_indent = if idx == 0 { indent } else { 0.0 };

        // Compute horizontal optical margin protrusion (start & end) when enabled.
        let mut start_hang_pt = 0.0_f32;
        if hanging.hangs_first()
            && is_para_start
            && matches!(
                eff_align,
                TextAlign::Left | TextAlign::Start | TextAlign::Justify
            )
            && let Some(first_run) = line.runs.iter().find(|r| !r.text.is_empty())
            && let Some(fc) = first_run.text.chars().next()
        {
            let factor = crate::ja::horizontal_optical_start_hang_factor(fc, hanging);
            if factor > 0.0 {
                let first_adv = first_run
                    .glyphs
                    .first()
                    .map(|g| g.x_advance_pt)
                    .unwrap_or(first_run.font_size_pt * 0.5);
                start_hang_pt = first_adv * factor;
            }
        }

        let mut end_hang_pt = 0.0_f32;
        if (hanging.hangs_end() || hanging.hangs_last())
            && let Some(last_run) = line
                .runs
                .iter()
                .rev()
                .find(|r| !r.text.trim_end().is_empty())
            && let Some(lc) = last_run.text.trim_end().chars().next_back()
        {
            let factor = crate::ja::horizontal_optical_end_hang_factor(lc, hanging, is_last);
            if factor > 0.0 {
                let last_adv = last_run
                    .glyphs
                    .last()
                    .map(|g| g.x_advance_pt)
                    .unwrap_or(last_run.font_size_pt * 0.5);
                end_hang_pt = last_adv * factor;
            }
        }

        let base_avail_w = (max_w - line_indent).max(12.0);
        let align_target_w = if end_hang_pt > 0.0
            && (matches!(eff_align, TextAlign::Right | TextAlign::End)
                || (eff_align == TextAlign::Justify || force_justify))
        {
            base_avail_w + end_hang_pt + start_hang_pt
        } else {
            base_avail_w + start_hang_pt
        };

        apply_line_alignment(line, align_target_w, eff_align, force_justify);

        let net_shift = line_indent - start_hang_pt;
        if net_shift != 0.0 {
            for r in &mut line.runs {
                r.inline_offset_pt += net_shift;
            }
            line.inline_size_pt = (line.inline_size_pt + net_shift).max(0.0);
        }
    }
}

fn measure_run_width(
    fid: FontId,
    text: &str,
    span: &InlineSpan,
    session: &mut crate::font::ShapingSession<'_>,
) -> f32 {
    let fonts = session.bundle();
    let eff_fs = fonts.effective_font_size(fid, span.font_size_pt);
    let resolved_vars = fonts.resolve_variations(
        fid,
        eff_fs,
        span.font_weight,
        span.optical_sizing == FontOpticalSizing::Auto,
        &span.font_variations,
    );
    let is_rtl = span.bidi_level % 2 == 1;
    (session.measure_run_advance_full(
        fid,
        text,
        eff_fs,
        is_rtl,
        &span.font_features,
        &resolved_vars,
        span.lang.as_deref(),
        span.letter_spacing_pt,
    ) + word_spacing_delta(text, span.word_spacing_pt))
    .max(0.0)
}

const MAX_HYPHEN_BREAKS_PER_TOKEN: usize = 64;

/// Find candidate hyphenation splits for a single-font token under `hyphens`, returning
/// `(clean_text_without_shy, sorted_break_byte_offsets_in_clean_text)`.
fn greedy_hyphen_candidates(raw: &str, hyphens: Hyphens) -> (String, Vec<usize>) {
    let mut clean = String::with_capacity(raw.len());
    let mut manual_breaks = Vec::new();
    for ch in raw.chars() {
        if ch == '\u{00AD}' {
            if !clean.is_empty()
                && manual_breaks.len() < MAX_HYPHEN_BREAKS_PER_TOKEN
                && manual_breaks.last().copied() != Some(clean.len())
            {
                manual_breaks.push(clean.len());
            }
        } else {
            clean.push(ch);
        }
    }
    match hyphens {
        Hyphens::None => (clean, Vec::new()),
        Hyphens::Manual => (clean, manual_breaks),
        Hyphens::Auto => {
            if !manual_breaks.is_empty() {
                (clean, manual_breaks)
            } else {
                let trimmed = clean.trim_end_matches(' ');
                let mut auto_breaks = crate::linebreak::hyphen::hyphenate_word(trimmed);
                auto_breaks.truncate(MAX_HYPHEN_BREAKS_PER_TOKEN);
                (clean, auto_breaks)
            }
        }
    }
}

fn is_kinsoku_segment(runs: &[(FontId, &str, &InlineSpan, f32)], line_break: LineBreak) -> bool {
    let mut first_ch: Option<char> = None;
    let mut last_ch: Option<char> = None;
    let mut prev_ch: Option<char> = None;
    let mut has_inseparable = false;
    for &(_, part, _, _) in runs {
        for ch in part
            .chars()
            .filter(|&c| c != '\u{00AD}' && !c.is_whitespace())
        {
            if first_ch.is_none() {
                first_ch = Some(ch);
            }
            if let Some(p) = prev_ch
                && crate::ja::is_inseparable_pair(p, ch)
            {
                has_inseparable = true;
            }
            prev_ch = Some(ch);
            last_ch = Some(ch);
        }
    }
    has_inseparable
        || first_ch.is_some_and(crate::ja::is_kinsoku_no_end)
        || last_ch.is_some_and(|c| crate::ja::is_kinsoku_no_start(c, line_break))
}

#[allow(clippy::too_many_arguments)]
fn place_text_chunk(
    text: &str,
    styles: &[(usize, &InlineSpan)],
    max_w: f32,
    first_max_w: f32,
    line_height_override: Option<f32>,
    session: &mut crate::font::ShapingSession<'_>,
    segmenter: &icu_segmenter::LineSegmenterBorrowed<'_>,
    cur: &mut PendingLine,
    lines: &mut Vec<ShapedLine>,
    preserve_ws: bool,
    hyphens: Hyphens,
    hanging: HangingPunctuation,
    line_break: LineBreak,
) {
    let mut start = 0;
    let mut style_index = 0;
    let mut runs: Vec<(FontId, &str, &InlineSpan, f32)> = Vec::new();
    let mut split_buf: Vec<(FontId, &str)> = Vec::new();
    for end in segmenter.segment_str(text).skip(1) {
        runs.clear();
        let mut width = 0.0;
        while start < end {
            while styles[style_index].0 <= start {
                style_index += 1;
            }
            let (limit, span) = styles[style_index];
            let mut piece = &text[start..end.min(limit)];
            start = end.min(limit);
            if !preserve_ws && cur.is_empty() && runs.is_empty() {
                piece = piece.trim_start_matches(' ');
            }
            split_by_font_into(
                piece,
                span.font_family.as_deref(),
                span.bold,
                span.italic,
                span.mono,
                session.bundle(),
                &mut split_buf,
            );
            for &(fid, part) in &split_buf {
                let measured = if part.contains('\u{00AD}') {
                    let stripped = part.replace('\u{00AD}', "");
                    measure_run_width(fid, &stripped, span, session)
                } else {
                    measure_run_width(fid, part, span, session)
                };
                width += measured;
                runs.push((fid, part, span, measured));
            }
        }
        let base_available = if lines.is_empty() { first_max_w } else { max_w };
        let end_hang_slack = if !preserve_ws
            && hanging.hangs_end()
            && let Some(&(_, last_part, last_span, _)) = runs.last()
            && let Some(lc) = last_part.trim_end().chars().next_back()
        {
            let factor = crate::ja::horizontal_optical_end_hang_factor(lc, hanging, false);
            if factor > 0.0 {
                last_span.font_size_pt * factor
            } else {
                0.0
            }
        } else {
            0.0
        };
        let available = base_available + end_hang_slack;
        let kinsoku_seg = !preserve_ws && is_kinsoku_segment(&runs, line_break);
        let adjustment = |state: Option<JapaneseSpacing>| {
            let Some(mut trial) = state.filter(|_| !preserve_ws) else {
                return 0.;
            };
            let before = trial.delta;
            for &(_, part, span, _) in &runs {
                for c in part.chars().filter(|&c| c != '\u{00AD}') {
                    let _ = trial.consume(c, span.font_size_pt);
                }
            }
            let interior_shrink = if kinsoku_seg {
                trial.yakumono_shrink
            } else {
                0.0
            };
            trial.delta - before - trial.elastic - trial.end_space() - interior_shrink
        };

        // Try greedy hyphenation split for a single-run overflowing token when `hyphens` allows it.
        if !preserve_ws
            && hyphens != Hyphens::None
            && runs.len() == 1
            && cur.cursor_x + width + adjustment(cur.spacing) > available + 0.001
        {
            let (fid, raw_part, span, _) = runs[0];
            let (clean, breaks) = greedy_hyphen_candidates(raw_part, hyphens);
            if !breaks.is_empty() {
                let mut rest_start = 0usize;
                let mut did_hyphenate = false;
                loop {
                    let avail = if lines.is_empty() { first_max_w } else { max_w };
                    let rest = &clean[rest_start..];
                    let rest_trim = if cur.is_empty() {
                        rest.trim_start_matches(' ')
                    } else {
                        rest
                    };
                    let trim_delta = rest.len() - rest_trim.len();
                    rest_start += trim_delta;
                    if rest_trim.is_empty() {
                        break;
                    }
                    let rest_w = measure_run_width(fid, rest_trim, span, session);
                    if cur.cursor_x + rest_w <= avail + 0.001 {
                        cur.push_run(
                            rest_trim,
                            fid,
                            span,
                            session,
                            line_height_override,
                            Some(rest_w),
                        );
                        break;
                    }
                    // Pick the widest fitting hyphenation break point inside `rest_trim`.
                    let mut best_bp: Option<usize> = None;
                    let mut with_hyphen = String::with_capacity(clean.len() - rest_start + 1);
                    for &bp in &breaks {
                        if bp <= rest_start || bp >= clean.len() {
                            continue;
                        }
                        let prefix = &clean[rest_start..bp];
                        if prefix.trim().is_empty() {
                            continue;
                        }
                        with_hyphen.clear();
                        with_hyphen.push_str(prefix);
                        with_hyphen.push('-');
                        let w = measure_run_width(fid, &with_hyphen, span, session);
                        if cur.cursor_x + w <= avail + 0.001 {
                            best_bp = Some(bp);
                        } else {
                            break;
                        }
                    }
                    if let Some(bp) = best_bp {
                        with_hyphen.clear();
                        with_hyphen.push_str(&clean[rest_start..bp]);
                        with_hyphen.push('-');
                        cur.push_run(&with_hyphen, fid, span, session, line_height_override, None);
                        let next = cur.next_line(max_w);
                        let finished = std::mem::replace(cur, next);
                        lines.push(finished.finish(true, session));
                        rest_start = bp;
                        did_hyphenate = true;
                        continue;
                    }
                    if !cur.is_empty() {
                        let next = cur.next_line(max_w);
                        let finished = std::mem::replace(cur, next);
                        lines.push(finished.finish(true, session));
                        continue;
                    }
                    // Nothing fits even on an empty line; push remainder via fallback below.
                    cur.push_run(
                        rest_trim,
                        fid,
                        span,
                        session,
                        line_height_override,
                        Some(rest_w),
                    );
                    break;
                }
                if did_hyphenate || !cur.is_empty() {
                    continue;
                }
            }
        }

        if !cur.is_empty() && cur.cursor_x + width + adjustment(cur.spacing) > available + 0.001 {
            let next = cur.next_line(max_w);
            let finished = std::mem::replace(cur, next);
            lines.push(finished.finish(!preserve_ws, session));
        }
        let available = if lines.is_empty() { first_max_w } else { max_w };
        let fits = width + adjustment(cur.spacing) <= available + 0.001;
        for &(fid, mut s, span, measured) in &runs {
            let orig_len = s.len();
            let owned_stripped;
            if !preserve_ws && s.contains('\u{00AD}') {
                owned_stripped = s.replace('\u{00AD}', "");
                s = owned_stripped.as_str();
            }
            let mut trimmed_start = false;
            if !preserve_ws && cur.is_empty() {
                let trimmed = s.trim_start_matches(' ');
                if trimmed.len() != s.len() {
                    trimmed_start = true;
                    s = trimmed;
                }
            }
            if s.is_empty() {
                continue;
            }
            if fits {
                let pre =
                    (!trimmed_start && (s.len() == orig_len || !preserve_ws)).then_some(measured);
                cur.push_run(s, fid, span, session, line_height_override, pre);
                continue;
            }
            // Emergency wrapping for oversized words must preserve IVS and combining marks.
            // Use galloping + binary search over grapheme boundaries to keep worst-case O(N log N).
            let boundaries: Vec<usize> = icu_segmenter::GraphemeClusterSegmenter::new()
                .segment_str(s)
                .collect();
            let mut start_idx = 0usize;
            while start_idx + 1 < boundaries.len() {
                let limit = if lines.is_empty() { first_max_w } else { max_w };
                let chunk_start = boundaries[start_idx];
                let remainder = &s[chunk_start..];
                let rem_w = measure_run_width(fid, remainder, span, session);
                if cur.cursor_x + rem_w <= limit {
                    cur.push_run(
                        remainder,
                        fid,
                        span,
                        session,
                        line_height_override,
                        Some(rem_w),
                    );
                    break;
                }
                let first_end = boundaries[start_idx + 1];
                let first_w = measure_run_width(fid, &s[chunk_start..first_end], span, session);
                if cur.cursor_x + first_w > limit && !cur.is_empty() {
                    let next = cur.next_line(max_w);
                    let finished = std::mem::replace(cur, next);
                    lines.push(finished.finish(false, session));
                    continue;
                }
                // Find the widest prefix [start_idx..end_idx] that fits on the current line.
                let last_valid = boundaries.len() - 1;
                let mut lo = start_idx + 1;
                if cur.cursor_x + first_w <= limit && lo < last_valid {
                    let mut step = 1usize;
                    let mut hi = last_valid;
                    while lo + step < last_valid {
                        let probe = lo + step;
                        let w = measure_run_width(
                            fid,
                            &s[chunk_start..boundaries[probe]],
                            span,
                            session,
                        );
                        if cur.cursor_x + w <= limit {
                            lo = probe;
                            step = step.saturating_mul(2);
                        } else {
                            hi = probe;
                            break;
                        }
                    }
                    while lo + 1 < hi {
                        let mid = lo + (hi - lo) / 2;
                        let w =
                            measure_run_width(fid, &s[chunk_start..boundaries[mid]], span, session);
                        if cur.cursor_x + w <= limit {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                }
                cur.push_run(
                    &s[chunk_start..boundaries[lo]],
                    fid,
                    span,
                    session,
                    line_height_override,
                    None,
                );
                start_idx = lo;
                if start_idx + 1 < boundaries.len() {
                    let next = cur.next_line(max_w);
                    let finished = std::mem::replace(cur, next);
                    lines.push(finished.finish(false, session));
                }
            }
        }
    }
}
