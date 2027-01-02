// SPDX-License-Identifier: MIT OR Apache-2.0

//! Public data types and text-policy configuration for horizontal inline layout.

use serde::Serialize;

use crate::{
    box_tree::BoxId,
    font::{FontId, FontVariation, OpenTypeFeature, ShapedGlyph},
    style::{
        Direction, FontOpticalSizing, HangingPunctuation, Hyphens, LineBreak, OverprintMode,
        ParagraphStartBracket, ProcessingStep, RubyOverhang, TextAlign, TextAlignLast,
        TextAutospace, TextDecorationStyle, TextEmphasisPosition, TextSpacingTrim,
        TextUnderlinePosition, TextWrap, UnicodeBidi,
    },
};

use super::{
    ColorRgba, HorizontalEmphasisMark, HorizontalRubyBox, HorizontalWarichuBox, InlineRuby,
    InlineWarichu, PaintColor,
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
        let mut span = Self::plain(text, font_size_pt, bold, mono, color);
        span.paint = Some(paint);
        span
    }

    /// Return the print-aware [`PaintColor`] for this span, falling back to `self.color`.
    pub fn effective_paint(&self) -> PaintColor {
        self.paint.clone().unwrap_or(PaintColor::Rgba(self.color))
    }
}

/// A single font-homogeneous positioned glyph run within a [`ShapedLine`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PositionedRun {
    /// Font face identifier inside [`crate::font::FontBundle`].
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
