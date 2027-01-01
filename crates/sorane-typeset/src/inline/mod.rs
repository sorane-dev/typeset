// SPDX-License-Identifier: MIT OR Apache-2.0

//! Horizontal inline layout with UAX #14 line wrapping via `icu_segmenter`.

mod color;
mod optimal;
mod ruby;

use icu_segmenter::LineSegmenter;
use serde::Serialize;

pub use color::{ColorRgba, PaintColor, parse_css_color, parse_css_paint_color};
pub use ruby::{
    HorizontalEmphasisMark, HorizontalRubyBox, HorizontalRubyRun, HorizontalWarichuBox, InlineRuby,
    InlineWarichu, layout_horizontal_double_ruby, layout_horizontal_ruby,
    layout_horizontal_warichu, split_group_ruby_graphemes,
};

use crate::{
    box_tree::BoxId,
    font::{FontBundle, FontId, FontVariation, OpenTypeFeature, ShapedGlyph},
    style::{
        Direction, FontOpticalSizing, HangingPunctuation, Hyphens, LineBreak, OverprintMode,
        ParagraphStartBracket, ProcessingStep, RubyOverhang, TextAlign, TextAlignLast,
        TextAutospace, TextDecorationStyle, TextEmphasisPosition, TextSpacingTrim,
        TextUnderlinePosition, TextWrap, UnicodeBidi,
    },
};

fn is_solid_decoration_style(s: &TextDecorationStyle) -> bool {
    *s == TextDecorationStyle::Solid
}

fn is_auto_underline_position(p: &TextUnderlinePosition) -> bool {
    *p == TextUnderlinePosition::Auto
}

fn is_default_emphasis_position(p: &TextEmphasisPosition) -> bool {
    *p == TextEmphasisPosition::OverRight
}

fn is_auto_ruby_overhang(o: &RubyOverhang) -> bool {
    *o == RubyOverhang::Auto
}

/// One styled inline text span fed into the horizontal line breaker.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InlineSpan {
    /// UTF-8 span text.
    pub text: String,
    /// Font size in typographic points (`pt`).
    pub font_size_pt: f32,
    /// Numeric font weight (`100..=900`) used for variable font `wght` axis mapping.
    pub font_weight: u16,
    /// Bold weight preference.
    pub bold: bool,
    /// Italic/oblique style preference.
    pub italic: bool,
    /// Monospace family preference.
    pub mono: bool,
    /// Optional CSS `font-family` priority list override.
    pub font_family: Option<String>,
    /// Resolved OpenType features (`font-variant-*` merged with `font-feature-settings`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub font_features: Vec<OpenTypeFeature>,
    /// Explicit Variable Font axis coordinates (`font-variation-settings`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub font_variations: Vec<FontVariation>,
    /// Automatic `opsz` axis optical sizing policy (`font-optical-sizing`).
    pub optical_sizing: FontOpticalSizing,
    /// Inline direction (`direction: ltr | rtl`).
    pub direction: Direction,
    /// Bidirectional algorithm override (`unicode-bidi`).
    pub unicode_bidi: UnicodeBidi,
    /// Resolved UAX #9 embedding level assigned during BiDi preprocessing (`0` = LTR, odd = RTL).
    #[serde(default)]
    pub bidi_level: u8,
    /// Optional BCP 47 language tag from HTML `lang="..."` for Tagged PDF `/Lang`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// Foreground sRGBA color fallback.
    pub color: ColorRgba,
    /// Optional print-aware paint color (`DeviceCMYK` / `Separation` spot).
    pub paint: Option<PaintColor>,
    /// Optional hyperlink target URL.
    pub href: Option<String>,
    /// Whether to preserve whitespace and explicit newlines (`pre` / `pre-wrap`).
    pub preserve_whitespace: bool,
    /// Prevent soft line breaks inside this span (`white-space: nowrap`).
    #[serde(default)]
    pub no_wrap: bool,
    /// Raise run above baseline (used for `sup` and footnote call markers).
    pub superscript: bool,
    /// Lower run below baseline (used for `sub`).
    pub subscript: bool,
    /// Draw underline beneath this run (`u`, `ins`, `text-decoration: underline`).
    pub underline: bool,
    /// Draw strikethrough through this run (`del`, `s`, `text-decoration: line-through`).
    pub line_through: bool,
    /// Optional inline highlight/chip background fill (`mark`, `ins`, `code`, `kbd`).
    pub inline_bg: Option<PaintColor>,
    /// Optional inline chip border stroke (`code`, `kbd`, styled inline spans).
    pub inline_border: Option<PaintColor>,
    /// Additional horizontal glyph tracking in points (`letter-spacing`).
    pub letter_spacing_pt: f32,
    /// Additional horizontal word-separator advance in points (`word-spacing`).
    #[serde(default)]
    pub word_spacing_pt: f32,
    /// Optional underline offset in points (`text-underline-offset`).
    pub underline_offset_pt: Option<f32>,
    /// Optional decoration stroke thickness in points (`text-decoration-thickness`).
    pub decoration_thickness_pt: Option<f32>,
    /// Text decoration line style (`text-decoration-style`: solid/double/dotted/dashed/wavy).
    #[serde(default, skip_serializing_if = "is_solid_decoration_style")]
    pub decoration_style: TextDecorationStyle,
    /// Optional explicit text decoration color (`text-decoration-color`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoration_color: Option<PaintColor>,
    /// Underline placement (`text-underline-position`: auto/under/left/right).
    #[serde(default, skip_serializing_if = "is_auto_underline_position")]
    pub underline_position: TextUnderlinePosition,
    /// Footnote call attachment `(sequence_number, footnote_box_id)`.
    pub footnote_call: Option<(usize, BoxId)>,
    /// CSS `leader(pattern)` filler marker when `Some`.
    pub leader_pattern: Option<String>,
    /// Optional inline 2D MathML expression (`<math>`).
    pub inline_math: Option<crate::math::MathNode>,
    /// Optional horizontal 2-tier ruby annotation (`<ruby>`).
    pub inline_ruby: Option<InlineRuby>,
    /// Optional secondary (opposite-side) ruby annotation (`<rtc>`).
    pub secondary_ruby: Option<InlineRuby>,
    /// CSS Ruby `ruby-overhang` mode (`auto` | `none`, JLREQ §3.3.3).
    #[serde(default, skip_serializing_if = "is_auto_ruby_overhang")]
    pub ruby_overhang: RubyOverhang,
    /// Optional horizontal two-line inline note (`<span class="sorane-warichu">`, JLREQ §3.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_warichu: Option<InlineWarichu>,
    /// Optional emphasis mark character (`text-emphasis` / 圏点・傍点, JLREQ §3.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis_mark: Option<char>,
    /// Emphasis mark placement (`text-emphasis-position`: over/under, right/left).
    #[serde(default, skip_serializing_if = "is_default_emphasis_position")]
    pub emphasis_position: TextEmphasisPosition,
    /// Optional explicit emphasis mark fill color (`text-emphasis-color`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis_color: Option<PaintColor>,
    /// Commercial prepress overprint mode (`-sorane-overprint`).
    #[serde(default, skip_serializing_if = "OverprintMode::is_auto")]
    pub overprint: OverprintMode,
    /// Optional ISO 19593-1 PDF Processing Steps layer (`-sorane-processing-step`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing_step: Option<ProcessingStep>,
    /// Optional CSS `text-shadow` declaration applied behind the foreground glyphs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_shadow: Option<String>,
}

impl InlineSpan {
    /// Construct a plain text span with default superscript/footnote/leader metadata.
    pub fn plain(
        text: String,
        font_size_pt: f32,
        bold: bool,
        mono: bool,
        color: ColorRgba,
    ) -> Self {
        Self {
            text,
            font_size_pt,
            font_weight: if bold { 700 } else { 400 },
            bold,
            italic: false,
            mono,
            font_family: None,
            font_features: Vec::new(),
            font_variations: Vec::new(),
            optical_sizing: FontOpticalSizing::Auto,
            direction: Direction::Ltr,
            unicode_bidi: UnicodeBidi::Normal,
            bidi_level: 0,
            lang: None,
            color,
            paint: None,
            href: None,
            preserve_whitespace: false,
            no_wrap: false,
            superscript: false,
            subscript: false,
            underline: false,
            line_through: false,
            inline_bg: None,
            inline_border: None,
            letter_spacing_pt: 0.0,
            word_spacing_pt: 0.0,
            underline_offset_pt: None,
            decoration_thickness_pt: None,
            decoration_style: TextDecorationStyle::Solid,
            decoration_color: None,
            underline_position: TextUnderlinePosition::Auto,
            footnote_call: None,
            leader_pattern: None,
            inline_math: None,
            inline_ruby: None,
            secondary_ruby: None,
            ruby_overhang: RubyOverhang::Auto,
            inline_warichu: None,
            emphasis_mark: None,
            emphasis_position: TextEmphasisPosition::OverRight,
            emphasis_color: None,
            overprint: OverprintMode::Auto,
            processing_step: None,
            text_shadow: None,
        }
    }

    /// Construct a plain text span preserving a [`PaintColor`] (CMYK/spot/sRGBA).
    pub fn plain_paint(
        text: String,
        font_size_pt: f32,
        bold: bool,
        mono: bool,
        paint: PaintColor,
    ) -> Self {
        let color = paint.to_rgba_fallback();
        Self {
            text,
            font_size_pt,
            font_weight: if bold { 700 } else { 400 },
            bold,
            italic: false,
            mono,
            font_family: None,
            font_features: Vec::new(),
            font_variations: Vec::new(),
            optical_sizing: FontOpticalSizing::Auto,
            direction: Direction::Ltr,
            unicode_bidi: UnicodeBidi::Normal,
            bidi_level: 0,
            lang: None,
            color,
            paint: Some(paint),
            href: None,
            preserve_whitespace: false,
            no_wrap: false,
            superscript: false,
            subscript: false,
            underline: false,
            line_through: false,
            inline_bg: None,
            inline_border: None,
            letter_spacing_pt: 0.0,
            word_spacing_pt: 0.0,
            underline_offset_pt: None,
            decoration_thickness_pt: None,
            decoration_style: TextDecorationStyle::Solid,
            decoration_color: None,
            underline_position: TextUnderlinePosition::Auto,
            footnote_call: None,
            leader_pattern: None,
            inline_math: None,
            inline_ruby: None,
            secondary_ruby: None,
            ruby_overhang: RubyOverhang::Auto,
            inline_warichu: None,
            emphasis_mark: None,
            emphasis_position: TextEmphasisPosition::OverRight,
            emphasis_color: None,
            overprint: OverprintMode::Auto,
            processing_step: None,
            text_shadow: None,
        }
    }

    /// Return the print-aware [`PaintColor`] for this span, falling back to `self.color`.
    pub fn effective_paint(&self) -> PaintColor {
        self.paint.clone().unwrap_or(PaintColor::Rgba(self.color))
    }
}

/// A single font-homogeneous positioned glyph run within a [`ShapedLine`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PositionedRun {
    /// Font face identifier inside [`FontBundle`].
    pub font_id: FontId,
    /// Font size in points (`pt`).
    pub font_size_pt: f32,
    /// OpenType features applied when shaping this run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub font_features: Vec<OpenTypeFeature>,
    /// Resolved OpenType Variable Font axis coordinates applied when shaping/rendering this run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub font_variations: Vec<FontVariation>,
    /// Resolved UAX #9 embedding level (`0` = LTR, odd = RTL).
    #[serde(default)]
    pub bidi_level: u8,
    /// Optional BCP 47 language tag for Tagged PDF `/Lang`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// Foreground sRGBA fallback fill color.
    pub color: ColorRgba,
    /// Optional print-aware paint color (`DeviceCMYK` / `Separation` spot).
    pub paint: Option<PaintColor>,
    /// Original UTF-8 text covered by this run.
    pub text: String,
    /// Shaped glyph sequence.
    pub glyphs: Vec<ShapedGlyph>,
    /// Offset from line inline-start in points (`pt`).
    pub inline_offset_pt: f32,
    /// Advance width of this run in points (`pt`).
    pub advance_pt: f32,
    /// Vertical baseline shift in points (`pt`, negative lifts upward for superscripts).
    pub baseline_shift_pt: f32,
    /// Optional hyperlink target URL.
    pub href: Option<String>,
    /// Draw underline beneath this run.
    pub underline: bool,
    /// Draw strikethrough through this run.
    pub line_through: bool,
    /// Optional underline offset in points (`text-underline-offset`).
    pub underline_offset_pt: Option<f32>,
    /// Optional decoration stroke thickness in points (`text-decoration-thickness`).
    pub decoration_thickness_pt: Option<f32>,
    /// Text decoration line style (`text-decoration-style`: solid/double/dotted/dashed/wavy).
    #[serde(default, skip_serializing_if = "is_solid_decoration_style")]
    pub decoration_style: TextDecorationStyle,
    /// Optional explicit text decoration color (`text-decoration-color`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoration_color: Option<PaintColor>,
    /// Underline placement (`text-underline-position`).
    #[serde(default, skip_serializing_if = "is_auto_underline_position")]
    pub underline_position: TextUnderlinePosition,
    /// Optional inline highlight/chip background fill.
    pub inline_bg: Option<PaintColor>,
    /// Optional inline chip border stroke.
    pub inline_border: Option<PaintColor>,
    /// Additional horizontal glyph tracking in points (`letter-spacing`).
    pub letter_spacing_pt: f32,
    /// Additional horizontal word-separator advance in points (`word-spacing`).
    #[serde(default)]
    pub word_spacing_pt: f32,
    /// Optional laid-out inline 2D math expression.
    pub inline_math: Option<crate::math::MathBox>,
    /// Optional laid-out horizontal 2-tier ruby annotation.
    pub inline_ruby: Option<HorizontalRubyBox>,
    /// Optional laid-out horizontal two-line warichu note (JLREQ §3.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_warichu: Option<HorizontalWarichuBox>,
    /// Optional pre-shaped horizontal emphasis mark (`text-emphasis`, JLREQ §3.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis_mark: Option<HorizontalEmphasisMark>,
    /// Commercial prepress overprint mode (`-sorane-overprint`).
    #[serde(default, skip_serializing_if = "OverprintMode::is_auto")]
    pub overprint: OverprintMode,
    /// Optional ISO 19593-1 PDF Processing Steps layer (`-sorane-processing-step`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing_step: Option<ProcessingStep>,
    /// Optional CSS `text-shadow` declaration applied behind the foreground glyphs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_shadow: Option<String>,
}

impl PositionedRun {
    /// Return the print-aware [`PaintColor`] for this run, falling back to `self.color`.
    pub fn effective_paint(&self) -> PaintColor {
        self.paint.clone().unwrap_or(PaintColor::Rgba(self.color))
    }
}

/// One wrapped and aligned horizontal line of shaped runs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShapedLine {
    /// Ordered glyph runs along the inline axis.
    pub runs: Vec<PositionedRun>,
    /// Total inline width of the line content in points (`pt`).
    pub inline_size_pt: f32,
    /// Maximum ascent above baseline in points (`pt`).
    pub ascent_pt: f32,
    /// Maximum descent below baseline in points (`pt`).
    pub descent_pt: f32,
    /// Total line height (`pt`).
    pub line_height_pt: f32,
    /// Footnote calls referenced on this specific line `(seq_num, footnote_box_id)`.
    pub footnote_calls: Vec<(usize, BoxId)>,
}

/// Collapse runs of ASCII whitespace to a single space when `!preserve_whitespace`.
fn collapse_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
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
    out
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
    if text.is_empty() {
        return Vec::new();
    }
    if text.is_ascii() {
        if let Some(fid) = fonts.select_font_for_ascii_slice(text, font_family, bold, italic, mono)
        {
            return vec![(fid, text)];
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
            return Vec::new();
        };
        let mut out = Vec::new();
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
        return out;
    }

    let mut out = Vec::new();
    let clusters = crate::ja::iter_ivs_clusters(text);
    let Some(first) = clusters.first() else {
        return out;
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
        return out;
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
    out
}

fn resolve_last_line_align(align: TextAlign, align_last: TextAlignLast) -> TextAlign {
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
fn justify_line_runs(runs: &mut [PositionedRun], max_inline_pt: f32, force_justify: bool) -> f32 {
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

fn apply_line_alignment(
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
struct JapaneseSpacing {
    previous: Option<(char, f32)>,
    delta: f32,
    elastic: f32,
    yakumono_shrink: f32,
    spacing_trim: TextSpacingTrim,
    autospace: TextAutospace,
    /// Optional override for line-start opening bracket half-width trimming (`Some(false)` for
    /// `ParagraphStartBracket::FullWidth` on line 0; `Some(true)` for `Flush`/`HalfWidth` on line 0).
    start_bracket_trim: Option<bool>,
}

impl JapaneseSpacing {
    fn with_policy(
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

    fn consume(&mut self, ch: char, size: f32) -> (f32, f32, f32) {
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

    fn end_space(&self) -> f32 {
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

struct PendingLine {
    spacing: Option<JapaneseSpacing>,
    spacing_trim: TextSpacingTrim,
    autospace: TextAutospace,
    start_bracket_trim: Option<bool>,
    limit: f32,
    runs: Vec<PositionedRun>,
    footnote_calls: Vec<(usize, BoxId)>,
    cursor_x: f32,
    ascent_pt: f32,
    descent_pt: f32,
    line_height_pt: f32,
    has_preserve_ws: bool,
}

fn effective_horizontal_cjk_features(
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

fn word_spacing_delta(text: &str, word_spacing_pt: f32) -> f32 {
    if word_spacing_pt.abs() <= 0.001 {
        return 0.0;
    }
    let spaces = text
        .chars()
        .filter(|&c| c == ' ' || c == '\u{00A0}')
        .count();
    spaces as f32 * word_spacing_pt
}

fn apply_letter_spacing(
    glyphs: &mut [ShapedGlyph],
    base_advance: f32,
    letter_spacing_pt: f32,
) -> f32 {
    apply_letter_and_word_spacing("", glyphs, base_advance, letter_spacing_pt, 0.0)
}

fn apply_letter_and_word_spacing(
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
    fn new(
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

    fn next_line(&self, limit: f32) -> Self {
        Self::new(
            self.spacing.is_some(),
            self.spacing_trim,
            self.autospace,
            None,
            limit,
        )
    }

    fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    fn push_run(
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

    fn push_math_box(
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

    fn push_ruby_box(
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

    fn push_warichu_box(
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

    fn trim_trailing_space(&mut self) {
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

    fn finish(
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
fn apply_line_ruby_overhang(merged: &mut [PositionedRun]) {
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

/// Extended layout options for horizontal inline flow.
#[derive(Debug, Clone, Copy, Default)]
pub struct InlineLayoutOptions {
    /// Primary line alignment (`text-align`).
    pub align: TextAlign,
    /// Last-line alignment (`text-align-last`).
    pub align_last: TextAlignLast,
    /// Optional line-height multiplier override relative to font size.
    pub line_height_override: Option<f32>,
    /// First-line indentation along the inline axis in points (`text-indent`).
    pub first_line_indent_pt: f32,
}

/// CSS Text 3/4 typography and wrapping policy for horizontal inline layout.
#[derive(Debug, Clone, Copy, Default)]
pub struct HorizontalTextPolicy {
    /// Line breaking strictness (`line-break`).
    pub line_break: LineBreak,
    /// Fullwidth punctuation spacing trim (`text-spacing-trim`).
    pub spacing_trim: TextSpacingTrim,
    /// Automatic CJK-Latin / CJK-numeric spacing (`text-autospace`).
    pub autospace: TextAutospace,
    /// Paragraph line-breaking strategy (`text-wrap`).
    pub text_wrap: TextWrap,
    /// Hyphenation policy (`hyphens`).
    pub hyphens: Hyphens,
    /// Hanging punctuation / optical margin policy (`hanging-punctuation`).
    pub hanging_punctuation: HangingPunctuation,
    /// Base inline direction (`direction: ltr | rtl`).
    pub direction: Direction,
    /// Bidirectional algorithm mode (`unicode-bidi`).
    pub unicode_bidi: UnicodeBidi,
    /// JLREQ §3.1.5 paragraph-start opening bracket alignment (`-sorane-paragraph-start-bracket`).
    pub paragraph_start_bracket: ParagraphStartBracket,
}

impl From<&crate::style::ComputedStyle> for HorizontalTextPolicy {
    fn from(style: &crate::style::ComputedStyle) -> Self {
        let line_break = if style.overflow_wrap() == crate::style::OverflowWrap::Anywhere {
            LineBreak::Anywhere
        } else {
            style.line_break
        };
        Self {
            line_break,
            spacing_trim: if style.space_all {
                TextSpacingTrim::SpaceAll
            } else {
                style.text_spacing_trim
            },
            autospace: style.text_autospace,
            text_wrap: style.text_wrap,
            hyphens: style.hyphens,
            hanging_punctuation: style.hanging_punctuation,
            direction: style.direction,
            unicode_bidi: style.unicode_bidi,
            paragraph_start_bracket: style.paragraph_start_bracket(),
        }
    }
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
    use icu_segmenter::options::{LineBreakOptions, LineBreakStrictness};
    let line_break = policy.line_break;
    let mut options = LineBreakOptions::default();
    options.strictness = Some(match line_break {
        LineBreak::Anywhere => LineBreakStrictness::Anywhere,
        LineBreak::Normal => LineBreakStrictness::Normal,
        LineBreak::Loose => LineBreakStrictness::Loose,
        LineBreak::Auto | LineBreak::Strict => LineBreakStrictness::Strict,
    });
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
    #[cfg(feature = "sea-line-break")]
    let segmenter = LineSegmenter::new_auto(options);
    #[cfg(not(feature = "sea-line-break"))]
    let segmenter = LineSegmenter::new_for_non_complex_scripts(options);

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
            &segmenter,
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
                        &segmenter,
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
                text.push_str(&collapse_whitespace(&next.text));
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
                    &segmenter,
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
    for end in segmenter.segment_str(text).skip(1) {
        let mut runs = Vec::new();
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
            let split = split_by_font(
                piece,
                span.font_family.as_deref(),
                span.bold,
                span.italic,
                span.mono,
                session.bundle(),
            );
            for (fid, part) in split {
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
                    for &bp in &breaks {
                        if bp <= rest_start || bp >= clean.len() {
                            continue;
                        }
                        let prefix = &clean[rest_start..bp];
                        if prefix.trim().is_empty() {
                            continue;
                        }
                        let with_hyphen = format!("{prefix}-");
                        let w = measure_run_width(fid, &with_hyphen, span, session);
                        if cur.cursor_x + w <= avail + 0.001 {
                            best_bp = Some(bp);
                        } else {
                            break;
                        }
                    }
                    if let Some(bp) = best_bp {
                        let with_hyphen = format!("{}-", &clean[rest_start..bp]);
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
        for (fid, mut s, span, measured) in runs {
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
