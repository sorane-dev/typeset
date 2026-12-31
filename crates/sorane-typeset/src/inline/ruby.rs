// SPDX-License-Identifier: MIT OR Apache-2.0

//! Horizontal 2-tier ruby (`<ruby><rb>...</rb><rt>...</rt></ruby>`) layout.

use serde::Serialize;

use crate::{
    font::{FontBundle, FontId, OpenTypeFeature, ShapedGlyph, canonicalize_features},
    style::{RubyAlign, RubyPosition},
};

use super::{ColorRgba, InlineSpan, PaintColor, apply_letter_spacing, split_by_font};

/// Horizontal 2-tier ruby annotation specification carried on an [`InlineSpan`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InlineRuby {
    /// Base text (`<rb>` / direct text inside `<ruby>`).
    pub base_text: String,
    /// Annotation text (`<rt>`).
    pub ruby_text: String,
    /// Placement (`over` or `under`).
    pub position: RubyPosition,
    /// Alignment/justification within the wider of base and ruby.
    pub align: RubyAlign,
    /// Annotation foreground sRGBA color fallback.
    pub ruby_color: ColorRgba,
    /// Optional print-aware annotation paint color.
    pub ruby_paint: Option<PaintColor>,
}

/// A single font-homogeneous run inside a [`HorizontalRubyBox`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HorizontalRubyRun {
    /// Font face identifier inside [`FontBundle`].
    pub font_id: FontId,
    /// Font size in points (`pt`).
    pub font_size_pt: f32,
    /// Print-aware foreground paint color.
    pub color: PaintColor,
    /// UTF-8 text covered by this run.
    pub text: String,
    /// Shaped glyphs relative to this run's origin.
    pub glyphs: Vec<ShapedGlyph>,
    /// X offset from the ruby box inline-start in points (`pt`).
    pub x_pt: f32,
    /// Baseline Y offset relative to the enclosing line baseline (`pt`, negative = above).
    pub y_offset_pt: f32,
    /// Advance width of this run in points (`pt`).
    pub advance_pt: f32,
}

/// Laid-out horizontal 2-tier ruby box (`<ruby><rb>...</rb><rt>...</rt></ruby>`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HorizontalRubyBox {
    /// Shaped base runs positioned on the line baseline.
    pub base_runs: Vec<HorizontalRubyRun>,
    /// Shaped ruby annotation runs positioned above or below the base.
    pub ruby_runs: Vec<HorizontalRubyRun>,
    /// Total inline advance width of the ruby box (`max(base_w, ruby_w)`).
    pub width_pt: f32,
    /// Total ascent above the line baseline (`pt`).
    pub ascent_pt: f32,
    /// Total descent below the line baseline (`pt`).
    pub descent_pt: f32,
    /// Start X offset of the base content relative to box start (`pt`).
    pub base_start_x_pt: f32,
    /// Total span width of the base content (`pt`).
    pub base_width_pt: f32,
    /// Start X offset of the ruby annotation relative to box start (`pt`).
    pub ruby_start_x_pt: f32,
    /// Total span width of the ruby annotation (`pt`).
    pub ruby_width_pt: f32,
    /// Ruby placement (`over` or `under`).
    pub position: RubyPosition,
    /// Ruby alignment/justification mode.
    pub align: RubyAlign,
    /// Un-stretched natural advance width of the base runs (`pt`), for JLREQ §3.3.3 overhang.
    #[serde(skip)]
    pub(crate) natural_base_width_pt: f32,
    /// Un-stretched per-glyph horizontal advances of `base_runs`, for JLREQ §3.3.3/§3.3.4 rebalance.
    #[serde(skip)]
    pub(crate) natural_base_glyph_advances: Vec<Vec<f32>>,
    /// Effective ruby font size (`pt`), for JLREQ §3.3.3 overhang limit calculation.
    #[serde(skip)]
    pub(crate) ruby_font_size_pt: f32,
    /// Whether JLREQ §3.3.3 overhang onto adjacent characters is permitted (`ruby-overhang: auto`).
    #[serde(skip)]
    pub(crate) allow_overhang: bool,
}

struct RubyPartStyle<'a> {
    font_size_pt: f32,
    font_family: Option<&'a str>,
    font_features: &'a [OpenTypeFeature],
    bold: bool,
    italic: bool,
    mono: bool,
    color: &'a PaintColor,
    letter_spacing_pt: f32,
}

fn shape_ruby_part(
    text: &str,
    style: &RubyPartStyle<'_>,
    fonts: &FontBundle,
) -> (Vec<HorizontalRubyRun>, f32, f32, f32) {
    let mut runs = Vec::new();
    let mut total_w = 0.0_f32;
    let mut max_ascent = 0.0_f32;
    let mut max_descent = 0.0_f32;
    for (fid, seg) in split_by_font(
        text,
        style.font_family,
        style.bold,
        style.italic,
        style.mono,
        fonts,
    ) {
        let mut shaped =
            fonts.shape_run_with_features(fid, seg, style.font_size_pt, style.font_features);
        let adv = apply_letter_spacing(
            &mut shaped.glyphs,
            shaped.advance_pt,
            style.letter_spacing_pt,
        );
        let m = fonts.metrics(fid, style.font_size_pt);
        max_ascent = max_ascent.max(m.ascent_pt);
        max_descent = max_descent.max(m.descent_pt);
        runs.push(HorizontalRubyRun {
            font_id: fid,
            font_size_pt: style.font_size_pt,
            color: style.color.clone(),
            text: seg.to_owned(),
            glyphs: shaped.glyphs,
            x_pt: total_w,
            y_offset_pt: 0.0,
            advance_pt: adv,
        });
        total_w += adv;
    }
    if max_ascent <= 0.0 {
        max_ascent = style.font_size_pt * 0.85;
    }
    if max_descent <= 0.0 {
        max_descent = style.font_size_pt * 0.25;
    }
    (runs, total_w, max_ascent, max_descent)
}

/// Position and optionally distribute glyphs inside `runs` across `target_w` according to `align`.
/// Returns `(visual_start_x, visual_span_width)`.
fn distribute_ruby_runs(
    runs: &mut [HorizontalRubyRun],
    target_w: f32,
    align: RubyAlign,
) -> (f32, f32) {
    let natural_w: f32 = runs.iter().map(|r| r.advance_pt).sum();
    if target_w <= natural_w + 0.001 || runs.is_empty() {
        let mut x = 0.0_f32;
        for r in runs.iter_mut() {
            r.x_pt = x;
            x += r.advance_pt;
        }
        return (0.0, natural_w);
    }
    let slack = target_w - natural_w;
    let total_glyphs: usize = runs.iter().map(|r| r.glyphs.len()).sum();
    match align {
        RubyAlign::Start => {
            let mut x = 0.0_f32;
            for r in runs.iter_mut() {
                r.x_pt = x;
                x += r.advance_pt;
            }
            (0.0, natural_w)
        }
        RubyAlign::Center => {
            let lead = slack * 0.5;
            let mut x = lead;
            for r in runs.iter_mut() {
                r.x_pt = x;
                x += r.advance_pt;
            }
            (lead, natural_w)
        }
        RubyAlign::SpaceBetween => {
            if total_glyphs <= 1 {
                let lead = slack * 0.5;
                let mut x = lead;
                for r in runs.iter_mut() {
                    r.x_pt = x;
                    x += r.advance_pt;
                }
                return (lead, natural_w);
            }
            let extra = slack / (total_glyphs - 1) as f32;
            let mut idx = 0usize;
            let mut x = 0.0_f32;
            for r in runs.iter_mut() {
                r.x_pt = x;
                for g in &mut r.glyphs {
                    if idx + 1 < total_glyphs {
                        g.x_advance_pt += extra;
                        r.advance_pt += extra;
                    }
                    idx += 1;
                }
                x += r.advance_pt;
            }
            (0.0, x)
        }
        RubyAlign::SpaceAround => {
            if total_glyphs == 0 {
                return (0.0, 0.0);
            }
            let extra = slack / total_glyphs as f32;
            let lead = extra * 0.5;
            let mut idx = 0usize;
            let mut x = lead;
            for r in runs.iter_mut() {
                r.x_pt = x;
                for g in &mut r.glyphs {
                    if idx + 1 < total_glyphs {
                        g.x_advance_pt += extra;
                        r.advance_pt += extra;
                    }
                    idx += 1;
                }
                x += r.advance_pt;
            }
            (lead, (x - lead).max(natural_w))
        }
    }
}

/// Lay out a horizontal 2-tier ruby annotation box (`<ruby><rb>...</rb><rt>...</rt></ruby>`).
pub fn layout_horizontal_ruby(
    ruby: &InlineRuby,
    span: &InlineSpan,
    fonts: &FontBundle,
) -> HorizontalRubyBox {
    let base_fs = span.font_size_pt.max(4.0);
    let ruby_fs = (base_fs * 0.5).max(4.5);
    let base_paint = span.effective_paint();
    let ruby_paint = ruby
        .ruby_paint
        .clone()
        .unwrap_or(PaintColor::Rgba(ruby.ruby_color));

    let mut ruby_features = Vec::with_capacity(span.font_features.len() + 1);
    ruby_features.push(OpenTypeFeature::new(*b"ruby", 1));
    ruby_features.extend_from_slice(&span.font_features);
    let ruby_features = canonicalize_features(&ruby_features);

    let (mut base_runs, base_w, base_ascent, base_descent) = shape_ruby_part(
        &ruby.base_text,
        &RubyPartStyle {
            font_size_pt: base_fs,
            font_family: span.font_family.as_deref(),
            font_features: &span.font_features,
            bold: span.bold,
            italic: span.italic,
            mono: span.mono,
            color: &base_paint,
            letter_spacing_pt: span.letter_spacing_pt,
        },
        fonts,
    );
    let (mut ruby_runs, ruby_w, ruby_ascent, ruby_descent) = shape_ruby_part(
        &ruby.ruby_text,
        &RubyPartStyle {
            font_size_pt: ruby_fs,
            font_family: span.font_family.as_deref(),
            font_features: &ruby_features,
            bold: false,
            italic: false,
            mono: false,
            color: &ruby_paint,
            letter_spacing_pt: 0.0,
        },
        fonts,
    );

    let box_w = base_w.max(ruby_w);
    let natural_base_glyph_advances: Vec<Vec<f32>> = base_runs
        .iter()
        .map(|r| r.glyphs.iter().map(|g| g.x_advance_pt).collect())
        .collect();
    let base_align = if base_w < box_w {
        RubyAlign::SpaceAround
    } else {
        RubyAlign::Start
    };
    let (base_start_x_pt, base_width_pt) = distribute_ruby_runs(&mut base_runs, box_w, base_align);
    let (ruby_start_x_pt, ruby_width_pt) = distribute_ruby_runs(&mut ruby_runs, box_w, ruby.align);

    let gap = (base_fs * 0.08).max(0.6);
    let (ruby_y, ascent_pt, descent_pt) = match ruby.position {
        RubyPosition::Over => (
            -(base_ascent + gap + ruby_descent),
            base_ascent + gap + ruby_descent + ruby_ascent,
            base_descent,
        ),
        RubyPosition::Under => (
            base_descent + gap + ruby_ascent,
            base_ascent,
            base_descent + gap + ruby_ascent + ruby_descent,
        ),
    };
    for rr in &mut ruby_runs {
        rr.y_offset_pt = ruby_y;
    }

    HorizontalRubyBox {
        base_runs,
        ruby_runs,
        width_pt: box_w,
        ascent_pt,
        descent_pt,
        base_start_x_pt,
        base_width_pt,
        ruby_start_x_pt,
        ruby_width_pt,
        position: ruby.position,
        align: ruby.align,
        natural_base_width_pt: base_w,
        natural_base_glyph_advances,
        ruby_font_size_pt: ruby_fs,
        allow_overhang: span.ruby_overhang != crate::style::RubyOverhang::None,
    }
}

/// Lay out a horizontal double-sided ruby box (`<ruby>` with both over and under annotations,
/// e.g. `<ruby><rb>漢字</rb><rt>かんじ</rt><rtc style="ruby-position: under"><rt>Kanji</rt></rtc></ruby>`).
///
/// Both primary and secondary annotation runs are positioned into `ruby_runs` with their
/// respective vertical offsets (`y_offset_pt < 0` above baseline, `> 0` below baseline) and
/// both `ascent_pt` and `descent_pt` are expanded so neither tier collides with neighboring lines.
pub fn layout_horizontal_double_ruby(
    primary: &InlineRuby,
    secondary: &InlineRuby,
    span: &InlineSpan,
    fonts: &FontBundle,
) -> HorizontalRubyBox {
    let base_fs = span.font_size_pt.max(4.0);
    let ruby_fs = (base_fs * 0.5).max(4.5);
    let base_paint = span.effective_paint();
    let pri_paint = primary
        .ruby_paint
        .clone()
        .unwrap_or(PaintColor::Rgba(primary.ruby_color));
    let sec_paint = secondary
        .ruby_paint
        .clone()
        .unwrap_or(PaintColor::Rgba(secondary.ruby_color));

    let mut ruby_features = Vec::with_capacity(span.font_features.len() + 1);
    ruby_features.push(OpenTypeFeature::new(*b"ruby", 1));
    ruby_features.extend_from_slice(&span.font_features);
    let ruby_features = canonicalize_features(&ruby_features);

    let (mut base_runs, base_w, base_ascent, base_descent) = shape_ruby_part(
        &primary.base_text,
        &RubyPartStyle {
            font_size_pt: base_fs,
            font_family: span.font_family.as_deref(),
            font_features: &span.font_features,
            bold: span.bold,
            italic: span.italic,
            mono: span.mono,
            color: &base_paint,
            letter_spacing_pt: span.letter_spacing_pt,
        },
        fonts,
    );
    let (mut pri_runs, pri_w, pri_ascent, pri_descent) = shape_ruby_part(
        &primary.ruby_text,
        &RubyPartStyle {
            font_size_pt: ruby_fs,
            font_family: span.font_family.as_deref(),
            font_features: &ruby_features,
            bold: false,
            italic: false,
            mono: false,
            color: &pri_paint,
            letter_spacing_pt: 0.0,
        },
        fonts,
    );
    let (mut sec_runs, sec_w, sec_ascent, sec_descent) = shape_ruby_part(
        &secondary.ruby_text,
        &RubyPartStyle {
            font_size_pt: ruby_fs,
            font_family: span.font_family.as_deref(),
            font_features: &ruby_features,
            bold: false,
            italic: false,
            mono: false,
            color: &sec_paint,
            letter_spacing_pt: 0.0,
        },
        fonts,
    );

    let box_w = base_w.max(pri_w).max(sec_w);
    let natural_base_glyph_advances: Vec<Vec<f32>> = base_runs
        .iter()
        .map(|r| r.glyphs.iter().map(|g| g.x_advance_pt).collect())
        .collect();
    let base_align = if base_w < box_w {
        RubyAlign::SpaceAround
    } else {
        RubyAlign::Start
    };
    let (base_start_x_pt, base_width_pt) = distribute_ruby_runs(&mut base_runs, box_w, base_align);
    let (ruby_start_x_pt, ruby_width_pt) =
        distribute_ruby_runs(&mut pri_runs, box_w, primary.align);
    let _ = distribute_ruby_runs(&mut sec_runs, box_w, secondary.align);

    let gap = (base_fs * 0.08).max(0.6);
    let mut ascent_pt = base_ascent;
    let mut descent_pt = base_descent;

    let place_tier = |runs: &mut [HorizontalRubyRun],
                      pos: RubyPosition,
                      r_asc: f32,
                      r_desc: f32,
                      ascent_pt: &mut f32,
                      descent_pt: &mut f32| {
        let y = match pos {
            RubyPosition::Over => {
                let y = -(*ascent_pt + gap + r_desc);
                *ascent_pt += gap + r_desc + r_asc;
                y
            }
            RubyPosition::Under => {
                let y = *descent_pt + gap + r_asc;
                *descent_pt += gap + r_asc + r_desc;
                y
            }
        };
        for rr in runs {
            rr.y_offset_pt = y;
        }
    };

    place_tier(
        &mut pri_runs,
        primary.position,
        pri_ascent,
        pri_descent,
        &mut ascent_pt,
        &mut descent_pt,
    );
    let sec_pos = if secondary.position == primary.position {
        match primary.position {
            RubyPosition::Over => RubyPosition::Under,
            RubyPosition::Under => RubyPosition::Over,
        }
    } else {
        secondary.position
    };
    place_tier(
        &mut sec_runs,
        sec_pos,
        sec_ascent,
        sec_descent,
        &mut ascent_pt,
        &mut descent_pt,
    );

    pri_runs.extend(sec_runs);

    HorizontalRubyBox {
        base_runs,
        ruby_runs: pri_runs,
        width_pt: box_w,
        ascent_pt,
        descent_pt,
        base_start_x_pt,
        base_width_pt,
        ruby_start_x_pt,
        ruby_width_pt,
        position: primary.position,
        align: primary.align,
        natural_base_width_pt: base_w,
        natural_base_glyph_advances,
        ruby_font_size_pt: ruby_fs,
        allow_overhang: span.ruby_overhang != crate::style::RubyOverhang::None,
    }
}

/// Apply JLREQ §3.3.3 ruby overhang onto eligible adjacent characters and JLREQ §3.3.4
/// line-start shoulder / line-end foot alignment to a [`HorizontalRubyBox`] whose ruby text
/// is wider than its base text.
pub(crate) fn apply_horizontal_ruby_overhang(
    ruby: &mut HorizontalRubyBox,
    over_before: f32,
    over_after: f32,
    is_line_start: bool,
    is_line_end: bool,
) {
    let nat_base_w = ruby.natural_base_width_pt;
    let max_ruby_w = ruby.width_pt;
    if max_ruby_w <= nat_base_w + 0.01 {
        return;
    }
    let over_b = over_before.max(0.0);
    let over_a = over_after.max(0.0);
    let eff_slot_w = (max_ruby_w - over_b - over_a).max(nat_base_w);

    // Reset base glyph advances to their natural widths before re-distributing within `eff_slot_w`.
    for (run, nat_advs) in ruby
        .base_runs
        .iter_mut()
        .zip(ruby.natural_base_glyph_advances.iter())
    {
        let mut adv = 0.0_f32;
        for (g, &nat) in run.glyphs.iter_mut().zip(nat_advs.iter()) {
            g.x_advance_pt = nat;
            adv += nat;
        }
        run.advance_pt = adv;
    }

    let (base_start_x_pt, base_width_pt) = if is_line_start && !is_line_end {
        // JLREQ §3.3.4 line-start shoulder alignment (行頭肩付き): align base & ruby flush-start.
        distribute_ruby_runs(&mut ruby.base_runs, eff_slot_w, RubyAlign::Start)
    } else if is_line_end && !is_line_start {
        // JLREQ §3.3.4 line-end foot alignment (行末足付き): align base & ruby flush-end.
        let lead = (eff_slot_w - nat_base_w).max(0.0);
        let mut x = lead;
        for r in &mut ruby.base_runs {
            r.x_pt = x;
            x += r.advance_pt;
        }
        (lead, nat_base_w)
    } else {
        let base_align = if nat_base_w < eff_slot_w {
            RubyAlign::SpaceAround
        } else {
            RubyAlign::Start
        };
        distribute_ruby_runs(&mut ruby.base_runs, eff_slot_w, base_align)
    };

    // Shift ruby annotation runs into `[-over_b, eff_slot_w + over_a]` so overhang sits cleanly
    // above/below neighboring characters (and flush-start / flush-end at line edges).
    let ruby_span_x = -over_b;
    let ruby_shift = if is_line_start && !is_line_end {
        -ruby.ruby_start_x_pt
    } else if is_line_end && !is_line_start {
        (eff_slot_w - ruby.ruby_width_pt) - ruby.ruby_start_x_pt
    } else {
        ruby_span_x
    };
    if ruby_shift.abs() > 0.001 {
        for rr in &mut ruby.ruby_runs {
            rr.x_pt += ruby_shift;
        }
        ruby.ruby_start_x_pt += ruby_shift;
    }
    ruby.base_start_x_pt = base_start_x_pt;
    ruby.base_width_pt = base_width_pt;
    ruby.width_pt = eff_slot_w;
}

/// Pre-shaped horizontal emphasis mark (`text-emphasis` / 圏点・傍点, JLREQ §3.5) attached
/// to a [`super::PositionedRun`] so each non-whitespace cluster receives a centered mark above.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HorizontalEmphasisMark {
    /// Font face identifier inside [`FontBundle`].
    pub font_id: FontId,
    /// Emphasis mark font size (`0.5 * base_fs`, min `4.5pt`).
    pub font_size_pt: f32,
    /// Resolved emphasis glyph text (e.g., `"﹅"`, `"•"`, `"●"`).
    pub text: String,
    /// Shaped glyph sequence for one emphasis mark.
    pub glyphs: Vec<ShapedGlyph>,
    /// Horizontal advance width of one mark in points (`pt`).
    pub advance_pt: f32,
    /// Baseline Y offset relative to the enclosing line baseline (`pt`, negative = above, positive = below).
    pub y_offset_pt: f32,
    /// Optional explicit emphasis mark fill color (`text-emphasis-color`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<PaintColor>,
}

/// Horizontal two-line inline note (`<span class="sorane-warichu">`, JLREQ §3.4) carried on
/// an [`InlineSpan`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InlineWarichu {
    /// Plain note text without enclosing brackets (matching vertical warichu).
    pub text: String,
}

/// Laid-out horizontal two-line warichu box (top half-size line + bottom half-size line).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HorizontalWarichuBox {
    /// Top half-size line runs (`y_offset_pt` in upper half of the em-box).
    pub top_runs: Vec<HorizontalRubyRun>,
    /// Bottom half-size line runs (`y_offset_pt` in lower half of the em-box).
    pub bottom_runs: Vec<HorizontalRubyRun>,
    /// Total inline advance width (`max(top_w, bottom_w)`).
    pub width_pt: f32,
    /// Total ascent above the enclosing line baseline (`pt`).
    pub ascent_pt: f32,
    /// Total descent below the enclosing line baseline (`pt`).
    pub descent_pt: f32,
}

/// Lay out a horizontal two-line warichu note (JLREQ §3.4) into one or more balanced
/// [`HorizontalWarichuBox`] chunks that each fit within `max_w` while respecting kinsoku.
pub fn layout_horizontal_warichu(
    warichu: &InlineWarichu,
    span: &InlineSpan,
    max_w: f32,
    fonts: &FontBundle,
) -> Vec<HorizontalWarichuBox> {
    layout_horizontal_warichu_with_first_w(warichu, span, max_w, max_w, fonts)
}

/// Lay out a horizontal two-line warichu note using `first_max_w` for the first chunk (so an
/// inline warichu can split cleanly across the remaining width at the end of a partially-filled
/// line per JLREQ §3.4.2) and `next_max_w` for continuation chunks.
pub(crate) fn layout_horizontal_warichu_with_first_w(
    warichu: &InlineWarichu,
    span: &InlineSpan,
    first_max_w: f32,
    next_max_w: f32,
    fonts: &FontBundle,
) -> Vec<HorizontalWarichuBox> {
    use crate::ja::{is_inseparable_pair, is_kinsoku_no_end, is_kinsoku_no_start};
    use crate::style::LineBreak;

    let text = warichu.text.as_str();
    if text.is_empty() {
        return Vec::new();
    }
    let base_fs = span.font_size_pt.max(4.0);
    let sub_fs = (base_fs * 0.5).max(4.5);
    let paint = span.effective_paint();
    let first_capacity = ((first_max_w.max(sub_fs * 2.0)) / sub_fs).floor().max(1.0) as usize;
    let next_capacity = ((next_max_w.max(sub_fs * 2.0)) / sub_fs).floor().max(1.0) as usize;
    let boundaries: Vec<usize> = icu_segmenter::GraphemeClusterSegmenter::new()
        .segment_str(text)
        .collect();
    let count = boundaries.len().saturating_sub(1);
    if count == 0 {
        return Vec::new();
    }

    let legal = |idx: usize| {
        let (a, b) = text.split_at(boundaries[idx]);
        let (Some(l), Some(r)) = (a.chars().next_back(), b.chars().next()) else {
            return true;
        };
        !is_kinsoku_no_end(l)
            && !is_kinsoku_no_start(r, LineBreak::Strict)
            && !is_inseparable_pair(l, r)
    };

    let base_fid = fonts
        .select_font_for_char_family(
            text.chars().next().unwrap_or('あ'),
            span.font_family.as_deref(),
            span.bold,
            span.italic,
            span.mono,
        )
        .unwrap_or(FontId(0));
    let bm = fonts.metrics(base_fid, base_fs);
    let base_ascent = if bm.ascent_pt > 0.0 {
        bm.ascent_pt
    } else {
        base_fs * 0.85
    };
    let base_descent = if bm.descent_pt > 0.0 {
        bm.descent_pt
    } else {
        base_fs * 0.25
    };
    let gap = (base_fs * 0.08).max(0.6);
    let part_style = RubyPartStyle {
        font_size_pt: sub_fs,
        font_family: span.font_family.as_deref(),
        font_features: &span.font_features,
        bold: span.bold,
        italic: span.italic,
        mono: span.mono,
        color: &paint,
        letter_spacing_pt: 0.0,
    };

    let mut out = Vec::new();
    let mut start = 0usize;
    while start < count {
        let capacity = if out.is_empty() {
            first_capacity
        } else {
            next_capacity
        };
        let max_end = (start + 2 * capacity).min(count);
        let end = (start + 1..=max_end)
            .rev()
            .find(|&idx| legal(idx))
            .unwrap_or(max_end);
        let mid = start + (end - start).div_ceil(2);
        let split = if end - start <= 1 {
            end
        } else {
            ((start + 1).max(end.saturating_sub(capacity))..=(start + capacity).min(end - 1))
                .filter(|&idx| legal(idx))
                .min_by_key(|idx| idx.abs_diff(mid))
                .unwrap_or(mid)
        };
        let top_text = &text[boundaries[start]..boundaries[split]];
        let bot_text = &text[boundaries[split]..boundaries[end]];
        let (mut top_runs, top_w, top_asc, top_desc) =
            shape_ruby_part(top_text, &part_style, fonts);
        let (mut bot_runs, bot_w, bot_asc, bot_desc) = if bot_text.is_empty() {
            (Vec::new(), 0.0, top_asc, top_desc)
        } else {
            shape_ruby_part(bot_text, &part_style, fonts)
        };

        let total_h = (top_asc + top_desc) + gap + (bot_asc + bot_desc);
        let mid_y = (base_descent - base_ascent) * 0.5;
        let top_box_top = mid_y - total_h * 0.5;
        let top_baseline = top_box_top + top_asc;
        let bottom_baseline = top_baseline + top_desc + gap + bot_asc;
        for r in &mut top_runs {
            r.y_offset_pt = top_baseline;
        }
        for r in &mut bot_runs {
            r.y_offset_pt = bottom_baseline;
        }
        out.push(HorizontalWarichuBox {
            top_runs,
            bottom_runs: bot_runs,
            width_pt: top_w.max(bot_w),
            ascent_pt: (-top_box_top).max(base_ascent),
            descent_pt: (bottom_baseline + bot_desc).max(base_descent),
        });
        start = end;
    }
    out
}

/// Split a multi-character group/jukugo ruby pair `(base, ruby)` into grapheme-aligned
/// `(sub_base, sub_ruby)` chunks so long ruby annotations can break cleanly across line boundaries.
///
/// Each base grapheme receives a deterministic proportional slice of the ruby graphemes (always
/// preserving every base and ruby character without loss). Returns a single-element vector when
/// splitting is not applicable (`base` has fewer than 2 graphemes or `ruby` is empty).
pub fn split_group_ruby_graphemes(base: &str, ruby: &str) -> Vec<(String, String)> {
    let seg = icu_segmenter::GraphemeClusterSegmenter::new();
    let base_bounds: Vec<usize> = seg.segment_str(base).collect();
    let ruby_bounds: Vec<usize> = seg.segment_str(ruby).collect();
    let n_base = base_bounds.len().saturating_sub(1);
    let n_ruby = ruby_bounds.len().saturating_sub(1);
    if n_base < 2 || n_ruby == 0 {
        return vec![(base.to_owned(), ruby.to_owned())];
    }
    let mut out = Vec::with_capacity(n_base);
    let mut prev_r = 0usize;
    for i in 0..n_base {
        let b_slice = &base[base_bounds[i]..base_bounds[i + 1]];
        let next_r = if i + 1 == n_base {
            n_ruby
        } else {
            ((i + 1) * n_ruby + n_base / 2) / n_base
        };
        let next_r = next_r.clamp(prev_r, n_ruby);
        let r_slice = &ruby[ruby_bounds[prev_r]..ruby_bounds[next_r]];
        prev_r = next_r;
        out.push((b_slice.to_owned(), r_slice.to_owned()));
    }
    out
}
