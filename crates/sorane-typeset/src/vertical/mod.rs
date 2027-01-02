// SPDX-License-Identifier: MIT OR Apache-2.0

//! Vertical (`vertical-rl`) inline layout engine with UAX #50 orientation, OpenType `vert` GSUB,
//! ruby annotations, tate-chu-yoko (`text-combine-upright: all`), emphasis marks (圏点),
//! JLREQ kinsoku shori, hanging punctuation, and IVS cluster preservation.

mod atomize;
mod line_finish;
mod optimal;

use atomize::{
    atomize_items, split_vertical_ruby_atom, split_vertical_warichu_atom, unwrap_prepress,
};
use line_finish::finish_vertical_line;
use optimal::{is_vertical_ascii_space, try_layout_vertical_optimal};

use serde::Serialize;

use crate::{
    box_tree::BoxId,
    font::{FontBundle, FontId, FontVariation, OpenTypeFeature, ShapedGlyph},
    inline::{ColorRgba, PaintColor},
    ja::{
        JlreqCharClass, classify_jlreq, is_hanging_punctuation_end, is_inseparable_pair,
        is_jlreq_opening_bracket, is_kinsoku_no_end, is_kinsoku_no_start,
        jlreq_divided_punct_after_em, jlreq_interior_shrink_em, vertical_yakumono_kerning_em,
    },
    style::{
        HangingPunctuation, LineBreak, OverprintMode, ParagraphStartBracket, ProcessingStep,
        RubyAlign, RubyOverhang, RubyPosition, TextAutospace, TextDecorationStyle,
        TextEmphasisPosition, TextOrientation, TextSpacingTrim, TextUnderlinePosition, TextWrap,
    },
};

fn is_solid_decoration_style(s: &TextDecorationStyle) -> bool {
    *s == TextDecorationStyle::Solid
}

fn is_auto_underline_position(p: &TextUnderlinePosition) -> bool {
    *p == TextUnderlinePosition::Auto
}

/// Optional vertical text decoration, emphasis, ruby-overhang, and warichu-bracket style
/// overrides carried via [`VerticalInlineItem::DecorationWrapped`].
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct VerticalDecorationStyle {
    /// Text decoration line style (`solid` | `double` | `dotted` | `dashed` | `wavy`).
    #[serde(default, skip_serializing_if = "is_solid_decoration_style")]
    pub decoration_style: TextDecorationStyle,
    /// Optional explicit text decoration color (`text-decoration-color`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoration_color: Option<PaintColor>,
    /// Underline placement (`text-underline-position`: left vs right 傍線).
    #[serde(default, skip_serializing_if = "is_auto_underline_position")]
    pub underline_position: TextUnderlinePosition,
    /// Optional underline offset in points (`text-underline-offset`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline_offset_pt: Option<f32>,
    /// Optional decoration stroke thickness in points (`text-decoration-thickness`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoration_thickness_pt: Option<f32>,
    /// Emphasis mark placement (`text-emphasis-position`: right vs left 圏点).
    #[serde(default)]
    pub emphasis_position: TextEmphasisPosition,
    /// Optional explicit emphasis mark fill color (`text-emphasis-color`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis_color: Option<PaintColor>,
    /// Optional emphasis mark inherited onto a `<ruby>` item (JLREQ §3.3.9 opposite-side placement).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ruby_emphasis_mark: Option<char>,
    /// CSS Ruby `ruby-overhang` mode (`auto` | `none`).
    #[serde(default)]
    pub ruby_overhang: RubyOverhang,
    /// Automatic surrounding warichu brackets (`（` / `）`, JLREQ §3.4.3).
    #[serde(default)]
    pub warichu_brackets: bool,
}

impl VerticalDecorationStyle {
    /// Return `true` when all fields hold their defaults.
    pub fn is_default(&self) -> bool {
        self.decoration_style == TextDecorationStyle::Solid
            && self.decoration_color.is_none()
            && self.underline_position == TextUnderlinePosition::Auto
            && self.underline_offset_pt.is_none()
            && self.decoration_thickness_pt.is_none()
            && self.emphasis_position == TextEmphasisPosition::OverRight
            && self.emphasis_color.is_none()
            && self.ruby_emphasis_mark.is_none()
            && self.ruby_overhang == RubyOverhang::Auto
            && !self.warichu_brackets
    }
}

/// Input inline item fed into the vertical (`vertical-rl`) line breaker.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum VerticalInlineItem {
    /// Normal styled text run.
    Text {
        /// UTF-8 text (IVS sequences preserved verbatim).
        text: String,
        /// Font size in points (`pt`).
        font_size_pt: f32,
        /// Bold weight preference.
        bold: bool,
        /// Monospace family preference.
        mono: bool,
        /// Optional CSS `font-family` priority list override.
        font_family: Option<String>,
        /// Foreground color.
        color: ColorRgba,
        /// UAX #50 / CSS `text-orientation` mode.
        orientation: TextOrientation,
        /// Optional emphasis mark character (`text-emphasis`).
        emphasis: Option<char>,
        /// Optional hyperlink target URL.
        href: Option<String>,
        /// Optional footnote call reference `(seq_num, footnote_box_id)`.
        footnote_call: Option<(usize, BoxId)>,
        /// Draw vertical side line (傍線 / underline).
        underline: bool,
        /// Draw vertical strikethrough line through column center.
        line_through: bool,
        /// Optional highlight background behind the vertical run.
        inline_bg: Option<ColorRgba>,
        /// Extra vertical tracking added per glyph (`letter-spacing`).
        letter_spacing_pt: f32,
    },
    /// Styled text run with explicit OpenType features (`font-feature-settings` / `font-variant-*`).
    StyledText {
        /// UTF-8 text (IVS sequences preserved verbatim).
        text: String,
        /// Font size in points (`pt`).
        font_size_pt: f32,
        /// Bold weight preference.
        bold: bool,
        /// Monospace family preference.
        mono: bool,
        /// Optional CSS `font-family` priority list override.
        font_family: Option<String>,
        /// Resolved OpenType features (`font-variant-*` merged with `font-feature-settings`).
        font_features: Vec<OpenTypeFeature>,
        /// Foreground color.
        color: ColorRgba,
        /// UAX #50 / CSS `text-orientation` mode.
        orientation: TextOrientation,
        /// Optional emphasis mark character (`text-emphasis`).
        emphasis: Option<char>,
        /// Optional hyperlink target URL.
        href: Option<String>,
        /// Optional footnote call reference `(seq_num, footnote_box_id)`.
        footnote_call: Option<(usize, BoxId)>,
        /// Draw vertical side line (傍線 / underline).
        underline: bool,
        /// Draw vertical strikethrough line through column center.
        line_through: bool,
        /// Optional highlight background behind the vertical run.
        inline_bg: Option<ColorRgba>,
        /// Extra vertical tracking added per glyph (`letter-spacing`).
        letter_spacing_pt: f32,
    },
    /// Atomic tate-chu-yoko (`text-combine-upright: all`) run laid out horizontally inside 1em.
    TateChuYoko {
        /// Short text combined horizontally upright.
        text: String,
        /// Base font size in points (`pt`).
        font_size_pt: f32,
        /// Bold weight preference.
        bold: bool,
        /// Foreground color.
        color: ColorRgba,
        /// Optional emphasis mark character.
        emphasis: Option<char>,
        /// Optional hyperlink target URL.
        href: Option<String>,
    },
    /// Tate-chu-yoko with CSS font selection and inline decorations.
    StyledTateChuYoko {
        /// Short text combined horizontally upright.
        text: String,
        /// Base font size in points (`pt`).
        font_size_pt: f32,
        /// Bold weight preference.
        bold: bool,
        /// Foreground color.
        color: ColorRgba,
        /// Optional emphasis mark character.
        emphasis: Option<char>,
        /// Optional hyperlink target URL.
        href: Option<String>,

        /// CSS family list.
        font_family: Option<String>,
        /// Monospace preference.
        mono: bool,
        /// Right-side underline.
        underline: bool,
        /// Center strike.
        line_through: bool,
        /// Highlight fill.
        inline_bg: Option<ColorRgba>,
    },

    /// Atomic ruby annotation unit (`<ruby>base<rt>annotation</rt></ruby>`).
    Ruby {
        /// Base characters.
        base: String,
        /// Ruby annotation text.
        ruby_text: String,
        /// Base font size in points (`pt`).
        font_size_pt: f32,
        /// Bold weight preference.
        bold: bool,
        /// Foreground color.
        color: ColorRgba,
        /// Annotation placement (`Over` = right side in `vertical-rl`, `Under` = left side).
        ruby_position: RubyPosition,
        /// Alignment along the base run.
        ruby_align: RubyAlign,
        /// Optional hyperlink target URL.
        href: Option<String>,
    },
    /// Dual-sided vertical ruby annotation (`<ruby>` with both over/right and under/left `<rtc>`).
    DoubleRuby {
        /// Base characters.
        base: String,
        /// Primary ruby annotation text.
        ruby_text: String,
        /// Secondary (opposite-side) ruby annotation text.
        secondary_ruby_text: String,
        /// Base font size in points (`pt`).
        font_size_pt: f32,
        /// Bold weight preference.
        bold: bool,
        /// Foreground color.
        color: ColorRgba,
        /// Primary annotation placement (`Over` = right in `vertical-rl`, `Under` = left).
        ruby_position: RubyPosition,
        /// Secondary annotation placement (opposite side of primary).
        secondary_ruby_position: RubyPosition,
        /// Alignment along the base run.
        ruby_align: RubyAlign,
        /// Optional hyperlink target URL.
        href: Option<String>,
    },
    /// Two short parallel columns of smaller text inside the main line.
    Warichu {
        /// Plain note without enclosing brackets.
        text: String,
        /// Surrounding size.
        font_size_pt: f32,
        /// Bold preference.
        bold: bool,
        /// Foreground.
        color: ColorRgba,
        /// Link target.
        href: Option<String>,
    },
    /// CSS `leader(pattern)` filler marker along the vertical inline axis.
    Leader {
        /// Repeating leader pattern string (rendered verbatim as specified).
        pattern: String,
        /// Font size in points (`pt`).
        font_size_pt: f32,
        /// Foreground color.
        color: ColorRgba,
        /// Optional CSS `font-family` priority list override.
        font_family: Option<String>,
    },
    /// Explicit line break (`<br>`).
    LineBreak,
    /// Wrapper attaching full [`PaintColor`] (CMYK / Spot) and commercial prepress scopes
    /// (`-sorane-overprint`, `-sorane-processing-step`) to any [`VerticalInlineItem`].
    PrepressWrapped {
        /// Optional full foreground paint overriding `color` on the wrapped item.
        paint: Option<PaintColor>,
        /// Optional full inline background paint overriding `inline_bg` on the wrapped item.
        inline_bg_paint: Option<PaintColor>,
        /// Effective commercial prepress overprint mode (`-sorane-overprint`).
        overprint: OverprintMode,
        /// Optional ISO 19593-1 PDF Processing Steps layer (`-sorane-processing-step`).
        processing_step: Option<ProcessingStep>,
        /// Wrapped vertical inline item.
        inner: Box<VerticalInlineItem>,
    },
    /// Wrapper attaching OpenType Variable Font axis coordinates (`font-variation-settings` /
    /// `font-weight` / `font-optical-sizing`) to any [`VerticalInlineItem`].
    VariationWrapped {
        /// Canonical OpenType variation settings (`wght`, `opsz`, etc.).
        font_variations: Vec<FontVariation>,
        /// Wrapped vertical inline item.
        inner: Box<VerticalInlineItem>,
    },
    /// Wrapper attaching vertical decoration/emphasis/ruby-overhang/warichu-bracket styling
    /// (JLREQ §3.3.3, §3.3.9–§3.3.10, §3.4.3) to any [`VerticalInlineItem`].
    DecorationWrapped {
        /// Decoration and emphasis style metadata.
        decoration: VerticalDecorationStyle,
        /// Wrapped vertical inline item.
        inner: Box<VerticalInlineItem>,
    },
    /// Kanbun Kundoku annotation mark (漢文訓点: 返り点 / 送り仮名 / 竪点) in vertical writing.
    KanbunAnnotation {
        /// Kind of Kanbun mark (`Kaeriten`, `Okurigana`, or `Tateten`).
        kind: KanbunMarkKind,
        /// Mark text (e.g. `"レ"`, `"一"`, `"ニテ"`, `"㆐"`).
        text: String,
        /// Surrounding base kanji font size in points (`pt`).
        font_size_pt: f32,
        /// Bold preference.
        bold: bool,
        /// Foreground fill color.
        color: ColorRgba,
    },
}

/// Kind of Kanbun Kundoku annotation mark (漢文訓点) in vertical text.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum KanbunMarkKind {
    /// Return mark (返り点: レ・一・二・三・上・中・下・甲・乙・丙・天・地・人) placed at the
    /// bottom-left of the preceding kanji with zero main-column advance.
    Kaeriten,
    /// Inflectional/reading suffix (送り仮名) placed at the bottom-right of the preceding kanji.
    Okurigana,
    /// Vertical linking mark (竪点 / ハイフン `㆐`) connecting compound kanji along the column center.
    Tateten,
}

/// A positioned glyph run within a [`VerticalShapedLine`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VerticalPositionedRun {
    /// Original square occupied by a combined run before glyph scaling.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub combined_em_pt: Option<f32>,
    /// Font face identifier inside [`FontBundle`].
    pub font_id: FontId,
    /// Effective font size in points (`pt`).
    pub font_size_pt: f32,
    /// Foreground fill color (sRGBA fallback).
    pub color: ColorRgba,
    /// Optional full foreground paint (`DeviceCMYK` / `Separation` spot color).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint: Option<PaintColor>,
    /// Original UTF-8 text covered by this run.
    pub text: String,
    /// Shaped glyph sequence.
    pub glyphs: Vec<ShapedGlyph>,
    /// Downward offset from the top of the vertical line in points (`pt`).
    pub inline_offset_pt: f32,
    /// Horizontal offset from the column centerline (`col_center_x`) in points (`pt`).
    /// Positive shifts rightward (ruby/emphasis marks); negative shifts leftward (TCY centering / `under` ruby).
    pub cross_offset_pt: f32,
    /// Vertical inline span consumed along the column (`pt`), or horizontal width for TCY/rotated runs.
    pub advance_pt: f32,
    /// Clockwise rotation angle in degrees (`0.0` for upright/TCY/ruby/emphasis, `90.0` for sideways runs).
    pub rotation_deg: f32,
    /// Optional hyperlink target URL.
    pub href: Option<String>,
    /// Draw vertical side line (傍線 / underline).
    pub underline: bool,
    /// Draw vertical strikethrough line through column center.
    pub line_through: bool,
    /// Vertical decoration line style (`solid` | `double` | `dotted` | `dashed` | `wavy`).
    #[serde(default, skip_serializing_if = "is_solid_decoration_style")]
    pub decoration_style: TextDecorationStyle,
    /// Optional explicit text decoration color (`text-decoration-color`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoration_color: Option<PaintColor>,
    /// Vertical underline placement (`text-underline-position`: left vs right 傍線).
    #[serde(default, skip_serializing_if = "is_auto_underline_position")]
    pub underline_position: TextUnderlinePosition,
    /// Optional underline offset in points (`text-underline-offset`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline_offset_pt: Option<f32>,
    /// Optional decoration stroke thickness in points (`text-decoration-thickness`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoration_thickness_pt: Option<f32>,
    /// Optional highlight background behind the vertical run (sRGBA fallback).
    pub inline_bg: Option<ColorRgba>,
    /// Optional full highlight background paint (`DeviceCMYK` / `Separation` spot color).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_bg_paint: Option<PaintColor>,
    /// Effective commercial prepress overprint mode (`-sorane-overprint`).
    #[serde(default, skip_serializing_if = "OverprintMode::is_auto")]
    pub overprint: OverprintMode,
    /// Optional ISO 19593-1 PDF Processing Steps layer (`-sorane-processing-step`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing_step: Option<ProcessingStep>,
    /// Resolved OpenType Variable Font axis coordinates applied to this run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub font_variations: Vec<FontVariation>,
}

impl VerticalPositionedRun {
    /// Return the effective foreground [`PaintColor`], preserving CMYK/Spot when present.
    pub fn effective_paint(&self) -> PaintColor {
        self.paint.clone().unwrap_or(PaintColor::Rgba(self.color))
    }

    /// Return the effective inline background [`PaintColor`], preserving CMYK/Spot when present.
    pub fn effective_inline_bg(&self) -> Option<PaintColor> {
        self.inline_bg_paint
            .clone()
            .or_else(|| self.inline_bg.map(PaintColor::Rgba))
    }
}

/// One laid-out vertical line (column) running top-to-bottom.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VerticalShapedLine {
    /// Ordered positioned runs inside this vertical line.
    pub runs: Vec<VerticalPositionedRun>,
    /// Total vertical length consumed along the column (`pt`).
    pub inline_size_pt: f32,
    /// Horizontal width allocated to this vertical line (`pt`), widening automatically for ruby/emphasis.
    pub line_pitch_pt: f32,
    /// Whether this line carries ruby annotations.
    pub has_ruby: bool,
    /// Footnote calls referenced on this specific vertical line `(seq_num, footnote_box_id)`.
    pub footnote_calls: Vec<(usize, BoxId)>,
}

#[derive(Debug, Clone)]
enum VAtomKind {
    Warichu {
        raw_text: String,
        bold: bool,
        columns: [Vec<ShapedVerticalSegment>; 2],
        color: ColorRgba,
        href: Option<String>,
    },
    Upright {
        text: String,
        font_id: FontId,
        font_size_pt: f32,
        font_features: Vec<OpenTypeFeature>,
        color: ColorRgba,
        emphasis: Option<char>,
        href: Option<String>,
        footnote_call: Option<(usize, BoxId)>,
        underline: bool,
        line_through: bool,
        inline_bg: Option<ColorRgba>,
        letter_spacing_pt: f32,
    },
    Rotated {
        text: String,
        font_id: FontId,
        font_size_pt: f32,
        color: ColorRgba,
        glyphs: Vec<ShapedGlyph>,
        href: Option<String>,
        footnote_call: Option<(usize, BoxId)>,
        underline: bool,
        line_through: bool,
        inline_bg: Option<ColorRgba>,
    },
    TateChuYoko {
        text: String,
        font_id: FontId,
        underline: bool,
        line_through: bool,
        inline_bg: Option<ColorRgba>,
        eff_font_size_pt: f32,
        base_font_size_pt: f32,
        color: ColorRgba,
        glyphs: Vec<ShapedGlyph>,
        horiz_advance_pt: f32,
        emphasis: Option<char>,
        href: Option<String>,
        footnote_call: Option<(usize, BoxId)>,
        shoulder_offset_pt: f32,
    },
    Ruby {
        base_font_size_pt: f32,
        bold: bool,
        color: ColorRgba,
        ruby_position: RubyPosition,
        ruby_align: RubyAlign,
        href: Option<String>,
        base_text: String,
        ruby_text: String,
        base_runs: Vec<(FontId, String, Vec<ShapedGlyph>, f32)>,
        ruby_runs: Vec<(FontId, String, Vec<ShapedGlyph>, f32)>,
        base_h: f32,
        ruby_h: f32,
        secondary_ruby_position: Option<RubyPosition>,
        secondary_ruby_runs: Vec<(FontId, String, Vec<ShapedGlyph>, f32)>,
        secondary_ruby_h: f32,
    },
    KanbunAnnotation {
        kind: KanbunMarkKind,
        base_font_size_pt: f32,
        mark_font_size_pt: f32,
        color: ColorRgba,
        runs: Vec<ShapedVerticalSegment>,
        total_h: f32,
    },
    Break,
}

#[derive(Debug, Clone)]
struct VAtom {
    kind: VAtomKind,
    first_char: char,
    last_char: char,
    advance_pt: f32,
    font_size_pt: f32,
    is_single_char: bool,
    has_side_annotation: bool,
    has_ruby: bool,
    lang: Option<String>,
    paint: Option<PaintColor>,
    inline_bg_paint: Option<PaintColor>,
    overprint: OverprintMode,
    processing_step: Option<ProcessingStep>,
    font_variations: Vec<FontVariation>,
    decoration: VerticalDecorationStyle,
}

/// Extended layout options for vertical (`vertical-rl`) inline flow.
#[derive(Debug, Clone, Copy, Default)]
pub struct VerticalLayoutOptions {
    /// First-line downward indentation in points (`text-indent`).
    pub first_line_indent_pt: f32,
    /// Justify non-final vertical lines to fill the column height (`text-align: justify`).
    pub justify: bool,
}

/// Lay out a sequence of [`VerticalInlineItem`] values into top-to-bottom [`VerticalShapedLine`] columns.
pub fn layout_vertical_items(
    items: &[VerticalInlineItem],
    max_inline_pt: f32,
    line_break: LineBreak,
    hanging: HangingPunctuation,
    line_height_mult: f32,
    fonts: &FontBundle,
) -> Vec<VerticalShapedLine> {
    layout_vertical_items_with_options(
        items,
        max_inline_pt,
        line_break,
        hanging,
        line_height_mult,
        VerticalLayoutOptions::default(),
        fonts,
    )
}

/// Lay out vertical inline items with optional first-line downward indentation (`text-indent`).
pub fn layout_vertical_items_with_indent(
    items: &[VerticalInlineItem],
    max_inline_pt: f32,
    line_break: LineBreak,
    hanging: HangingPunctuation,
    line_height_mult: f32,
    first_line_indent_pt: f32,
    fonts: &FontBundle,
) -> Vec<VerticalShapedLine> {
    layout_vertical_items_with_options(
        items,
        max_inline_pt,
        line_break,
        hanging,
        line_height_mult,
        VerticalLayoutOptions {
            first_line_indent_pt,
            justify: false,
        },
        fonts,
    )
}

/// Lay out vertical inline items with full indentation and justification options.
pub fn layout_vertical_items_with_options(
    items: &[VerticalInlineItem],
    max_inline_pt: f32,
    line_break: LineBreak,
    hanging: HangingPunctuation,
    line_height_mult: f32,
    opts: VerticalLayoutOptions,
    fonts: &FontBundle,
) -> Vec<VerticalShapedLine> {
    layout_vertical_with_spacing(
        items,
        max_inline_pt,
        VerticalSpacing {
            line_break,
            spacing_trim: TextSpacingTrim::Normal,
            autospace: TextAutospace::Normal,
            text_wrap: TextWrap::Wrap,
            paragraph_start_bracket: ParagraphStartBracket::Auto,
            jidori_target_pt: None,
            widow_chars: 0,
        },
        hanging,
        line_height_mult,
        opts,
        fonts,
    )
}

/// CSS Text 4 typography and wrapping policy for vertical (`vertical-rl`) inline layout.
#[derive(Debug, Clone, Copy, Default)]
pub struct VerticalTextPolicy {
    /// Line breaking strictness (`line-break`).
    pub line_break: LineBreak,
    /// Fullwidth punctuation spacing trim (`text-spacing-trim`).
    pub spacing_trim: TextSpacingTrim,
    /// Automatic CJK-Latin / CJK-numeric spacing (`text-autospace`).
    pub autospace: TextAutospace,
    /// Paragraph line-breaking strategy (`text-wrap`).
    pub text_wrap: TextWrap,
    /// JLREQ §3.1.5 paragraph-start opening bracket alignment (`-sorane-paragraph-start-bracket`).
    pub paragraph_start_bracket: ParagraphStartBracket,
}

impl From<&crate::style::ComputedStyle> for VerticalTextPolicy {
    fn from(style: &crate::style::ComputedStyle) -> Self {
        Self {
            line_break: style.line_break,
            spacing_trim: if style.space_all {
                TextSpacingTrim::SpaceAll
            } else {
                style.text_spacing_trim
            },
            autospace: style.text_autospace,
            text_wrap: style.text_wrap,
            paragraph_start_bracket: style.paragraph_start_bracket(),
        }
    }
}

/// Lay out vertical inline items with full CSS Text 4 policy (`line-break`, `text-spacing-trim`,
/// `text-autospace`, and `text-wrap`).
pub fn layout_vertical_items_with_policy(
    items: &[VerticalInlineItem],
    max_inline_pt: f32,
    policy: VerticalTextPolicy,
    hanging: HangingPunctuation,
    line_height_mult: f32,
    opts: VerticalLayoutOptions,
    fonts: &FontBundle,
) -> Vec<VerticalShapedLine> {
    layout_vertical_with_spacing(
        items,
        max_inline_pt,
        VerticalSpacing {
            line_break: policy.line_break,
            spacing_trim: policy.spacing_trim,
            autospace: policy.autospace,
            text_wrap: policy.text_wrap,
            paragraph_start_bracket: policy.paragraph_start_bracket,
            jidori_target_pt: None,
            widow_chars: 0,
        },
        hanging,
        line_height_mult,
        opts,
        fonts,
    )
}

#[derive(Clone, Copy)]
pub(crate) struct VerticalSpacing {
    pub(crate) line_break: LineBreak,
    pub(crate) spacing_trim: TextSpacingTrim,
    pub(crate) autospace: TextAutospace,
    pub(crate) text_wrap: TextWrap,
    pub(crate) paragraph_start_bracket: ParagraphStartBracket,
    pub(crate) jidori_target_pt: Option<f32>,
    pub(crate) widow_chars: u8,
}

impl VerticalSpacing {
    pub(crate) fn space_all(self) -> bool {
        self.spacing_trim == TextSpacingTrim::SpaceAll
    }

    pub(crate) fn trim_line_start(self) -> bool {
        !matches!(
            self.spacing_trim,
            TextSpacingTrim::SpaceAll | TextSpacingTrim::SpaceFirst
        )
    }
}

impl From<&crate::style::ComputedStyle> for VerticalSpacing {
    fn from(style: &crate::style::ComputedStyle) -> Self {
        Self {
            line_break: style.line_break,
            spacing_trim: if style.space_all {
                TextSpacingTrim::SpaceAll
            } else {
                style.text_spacing_trim
            },
            autospace: style.text_autospace,
            text_wrap: style.text_wrap,
            paragraph_start_bracket: style.paragraph_start_bracket(),
            jidori_target_pt: None,
            widow_chars: style.widow_chars(),
        }
    }
}

pub(crate) fn layout_vertical_with_spacing(
    items: &[VerticalInlineItem],
    max_inline_pt: f32,
    spacing: VerticalSpacing,
    hanging: HangingPunctuation,
    line_height_mult: f32,
    opts: VerticalLayoutOptions,
    fonts: &FontBundle,
) -> Vec<VerticalShapedLine> {
    layout_vertical_with_spacing_and_langs(
        items,
        &[],
        max_inline_pt,
        spacing,
        hanging,
        line_height_mult,
        opts,
        fonts,
    )
    .0
}

pub(crate) type VerticalLinesWithLangs = (Vec<VerticalShapedLine>, Vec<Vec<Option<String>>>);

#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_vertical_with_spacing_and_langs(
    items: &[VerticalInlineItem],
    item_langs: &[Option<String>],
    max_inline_pt: f32,
    spacing: VerticalSpacing,
    hanging: HangingPunctuation,
    line_height_mult: f32,
    opts: VerticalLayoutOptions,
    fonts: &FontBundle,
) -> VerticalLinesWithLangs {
    let line_break = spacing.line_break;
    if fonts.is_empty() || items.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let max_h = if spacing.text_wrap == TextWrap::NoWrap {
        f32::INFINITY
    } else {
        max_inline_pt.max(24.0)
    };
    if let Some(leader_idx) = items
        .iter()
        .position(|it| matches!(unwrap_prepress(it).0, VerticalInlineItem::Leader { .. }))
    {
        let bottom_clean: Vec<VerticalInlineItem> = items[leader_idx + 1..]
            .iter()
            .filter(|it| !matches!(unwrap_prepress(it).0, VerticalInlineItem::Leader { .. }))
            .cloned()
            .collect();
        let lines = layout_vertical_leader_items(
            &items[..leader_idx],
            &items[leader_idx],
            &bottom_clean,
            max_inline_pt.max(24.0),
            spacing,
            hanging,
            line_height_mult,
            opts,
            fonts,
        );
        let line_langs = lines.iter().map(|l| vec![None; l.runs.len()]).collect();
        return (lines, line_langs);
    }
    let raw_indent = opts
        .first_line_indent_pt
        .clamp(-max_inline_pt.max(24.0), max_inline_pt.max(24.0) * 0.5);
    let atoms = atomize_items(
        items,
        item_langs,
        fonts,
        max_inline_pt.max(24.0),
        spacing.spacing_trim,
    );
    if atoms.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let starts_with_open_bracket = atoms
        .iter()
        .find(|a| !is_vertical_ascii_space(a))
        .is_some_and(|a| {
            matches!(a.kind, VAtomKind::Upright { .. }) && is_jlreq_opening_bracket(a.first_char)
        });
    let (indent, first_start_bracket_trim) = if starts_with_open_bracket {
        match spacing.paragraph_start_bracket {
            ParagraphStartBracket::Auto => (raw_indent, None),
            ParagraphStartBracket::Flush => (0.0, Some(true)),
            ParagraphStartBracket::HalfWidth => (raw_indent, Some(true)),
            ParagraphStartBracket::FullWidth => (raw_indent, Some(false)),
        }
    } else {
        (raw_indent, None)
    };

    if matches!(spacing.text_wrap, TextWrap::Pretty | TextWrap::Balance)
        && let Some(opt_lines) = try_layout_vertical_optimal(
            &atoms,
            max_h,
            indent,
            first_start_bracket_trim,
            spacing,
            hanging,
            line_height_mult,
            opts,
            fonts,
        )
    {
        return opt_lines;
    }

    let line_start_trim = |is_first_line: bool, cur: &[VAtom], a: &VAtom| -> f32 {
        let should_trim = if is_first_line {
            first_start_bracket_trim.unwrap_or_else(|| spacing.trim_line_start())
        } else {
            spacing.trim_line_start()
        };
        if cur.is_empty()
            && should_trim
            && line_break != LineBreak::Anywhere
            && matches!(a.kind, VAtomKind::Upright { .. })
            && is_jlreq_opening_bracket(a.first_char)
        {
            (a.font_size_pt * 0.5).min((a.advance_pt - a.font_size_pt * 0.5).max(0.0))
        } else {
            0.0
        }
    };

    let effective_line_indent = |is_first_line: bool, cur_atoms: &[VAtom]| -> f32 {
        let base = if is_first_line { indent } else { 0.0 };
        if is_first_line
            && let Some(first) = cur_atoms.first()
            && crate::ja::is_hanging_punctuation_start(first.first_char, hanging)
        {
            let start_trim = line_start_trim(true, &[], first);
            let hang_w = (first.advance_pt - start_trim).max(0.0);
            return base - hang_w;
        }
        base
    };

    let mut lines = Vec::new();
    let mut line_langs = Vec::new();
    let mut cur: Vec<VAtom> = Vec::new();
    let mut prev_line_atoms: Option<(Vec<VAtom>, bool, f32, bool)> = None;
    let mut cursor_y = indent;
    let mut elastic = 0_f32;
    let mut yakumono_shrink = 0_f32;

    let mut atoms: std::collections::VecDeque<VAtom> = atoms.into();
    while let Some(atom) = atoms.pop_front() {
        if matches!(atom.kind, VAtomKind::Break) {
            let is_first = lines.is_empty();
            let line_indent = effective_line_indent(is_first, &cur);
            let (line, r_langs) = finish_vertical_line(
                &cur,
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
            lines.push(line);
            line_langs.push(r_langs);
            prev_line_atoms = Some((std::mem::take(&mut cur), is_first, line_indent, true));
            cursor_y = 0.0;
            elastic = 0.;
            yakumono_shrink = 0.;
            continue;
        }

        // Skip ASCII space at the very start of a vertical line.
        if cur.is_empty()
            && atom.is_single_char
            && atom.first_char == ' '
            && matches!(atom.kind, VAtomKind::Rotated { .. })
        {
            continue;
        }

        let is_first_line = lines.is_empty();
        let pair_adj = cur
            .last()
            .map_or(0.0, |prev| atom_pair_adjustment_pt(spacing, prev, &atom));
        let pair_shrink = cur
            .last()
            .map_or(0.0, |prev| pair_interior_shrink_pt(spacing, prev, &atom));
        let start_trim = line_start_trim(is_first_line, &cur, &atom);
        let mut eff_atom_adv = (atom.advance_pt - start_trim).max(0.0);
        if cur.is_empty()
            && is_first_line
            && crate::ja::is_hanging_punctuation_start(atom.first_char, hanging)
        {
            eff_atom_adv = 0.0;
        }

        // JLREQ §3.3.5: split overflowing multi-character group/jukugo ruby at grapheme boundaries.
        if cursor_y + pair_adj + eff_atom_adv > max_h
            && let Some(sub_atoms) = split_vertical_ruby_atom(&atom, fonts)
        {
            for sub in sub_atoms.into_iter().rev() {
                atoms.push_front(sub);
            }
            continue;
        }

        // JLREQ §3.4.2: split overflowing vertical warichu across the line-end boundary.
        if !cur.is_empty()
            && cursor_y + pair_adj + eff_atom_adv > max_h
            && matches!(atom.kind, VAtomKind::Warichu { .. })
        {
            let rem_h = (max_h - cursor_y - pair_adj).max(0.0);
            if let Some(sub_atoms) = split_vertical_warichu_atom(&atom, rem_h, max_h, fonts) {
                for sub in sub_atoms.into_iter().rev() {
                    atoms.push_front(sub);
                }
                continue;
            }
        }

        if cursor_y + pair_adj + eff_atom_adv <= max_h || cur.is_empty() {
            elastic += pair_adj.max(0.);
            yakumono_shrink += pair_shrink;
            cursor_y += pair_adj + eff_atom_adv;
            cur.push(atom);
            continue;
        }

        // Use the trailing half-em of a fullwidth mark before resorting
        // to hanging or push-out. Never strand a following closing mark.
        let over = cursor_y + pair_adj + eff_atom_adv - max_h;
        let trim = !spacing.space_all()
            && line_break == LineBreak::Strict
            && !hanging.forces_end()
            && matches!(atom.kind, VAtomKind::Upright { .. })
            && matches!(
                classify_jlreq(atom.first_char),
                JlreqCharClass::CommaPeriod | JlreqCharClass::ClosingBracket
            )
            && over <= atom.font_size_pt * 0.5;
        let hang = is_hanging_punctuation_end(atom.first_char, hanging)
            && over <= atom.font_size_pt * 1.05;
        if atom.is_single_char
            && (trim || hang)
            && !atoms
                .front()
                .is_some_and(|next| is_kinsoku_no_start(next.first_char, line_break))
        {
            cur.push(atom);
            let line_indent = if is_first_line { indent } else { 0.0 };
            let (mut line, r_langs) = finish_vertical_line(
                &cur,
                spacing,
                line_height_mult,
                line_indent,
                if is_first_line {
                    first_start_bracket_trim
                } else {
                    None
                },
                None,
                f32::INFINITY,
                fonts,
            );
            if trim
                && let Some(run) = line
                    .runs
                    .iter_mut()
                    .rev()
                    .find(|r| r.cross_offset_pt.abs() < 0.01)
                && let Some(glyph) = run.glyphs.last_mut()
            {
                let excess = (line.inline_size_pt - max_h)
                    .max(0.)
                    .min((-glyph.y_advance_pt - run.font_size_pt * 0.5).max(0.));
                glyph.y_advance_pt += excess;
                run.advance_pt -= excess;
                line.inline_size_pt -= excess;
            }
            lines.push(line);
            line_langs.push(r_langs);
            prev_line_atoms = Some((std::mem::take(&mut cur), is_first_line, line_indent, false));
            cursor_y = 0.0;
            elastic = 0.;
            yakumono_shrink = 0.;
            continue;
        }

        // JLREQ §3.8.2–§3.8.3 push-in priority (追い込み優先): recover trailing end-mark blank,
        // interior built-in punctuation spaces, and elastic positive gaps before pushing out
        // a kinsoku-constrained atom to the next column.
        let is_kinsoku_overflow = line_break != LineBreak::Anywhere
            && (is_kinsoku_no_start(atom.first_char, line_break)
                || cur.last().is_some_and(|prev| {
                    is_kinsoku_no_end(prev.last_char)
                        || is_inseparable_pair(prev.last_char, atom.first_char)
                }));
        let end_trim_avail = if !spacing.space_all()
            && line_break == LineBreak::Strict
            && !hanging.forces_end()
            && matches!(atom.kind, VAtomKind::Upright { .. })
            && matches!(
                classify_jlreq(atom.first_char),
                JlreqCharClass::CommaPeriod | JlreqCharClass::ClosingBracket
            ) {
            (atom.font_size_pt * 0.5).min((atom.advance_pt - atom.font_size_pt * 0.5).max(0.0))
        } else {
            0.0
        };
        let push_in_budget = if is_kinsoku_overflow && !spacing.space_all() {
            end_trim_avail + yakumono_shrink + pair_shrink + elastic + pair_adj.max(0.0)
        } else {
            elastic + pair_adj.max(0.0)
        };
        if line_break == LineBreak::Strict && over <= push_in_budget + 0.001 {
            elastic += pair_adj.max(0.);
            yakumono_shrink += pair_shrink;
            cursor_y += pair_adj + eff_atom_adv;
            cur.push(atom);
            continue;
        }

        // JLREQ kinsoku push-out (追い出し): move trailing prohibited characters with `atom` to the next column.
        let mut split = cur.len();
        let mut next = &atom;
        let mut carry_height = atom.advance_pt;
        while line_break != LineBreak::Anywhere && split > 0 {
            let prev = &cur[split - 1];
            if !is_kinsoku_no_start(next.first_char, line_break)
                && !matches!(next.kind, VAtomKind::KanbunAnnotation { .. })
                && !is_kinsoku_no_end(prev.last_char)
                && !is_inseparable_pair(prev.last_char, next.first_char)
            {
                break;
            }
            carry_height += prev.advance_pt + atom_pair_adjustment_pt(spacing, prev, next);
            // No legal break fits (e.g. digits longer than a column).
            // Keep the original full column rather than leaving a single digit.
            if split == 1 || carry_height > max_h {
                split = cur.len();
                break;
            }
            split -= 1;
            next = prev;
        }
        let carried = cur.split_off(split);

        let line_indent = effective_line_indent(is_first_line, &cur);
        let justify_target = opts.justify.then_some(max_h);
        let (line, r_langs) = finish_vertical_line(
            &cur,
            spacing,
            line_height_mult,
            line_indent,
            if is_first_line {
                first_start_bracket_trim
            } else {
                None
            },
            justify_target,
            max_h,
            fonts,
        );
        lines.push(line);
        line_langs.push(r_langs);
        prev_line_atoms = Some((std::mem::take(&mut cur), is_first_line, line_indent, false));
        cursor_y = 0.0;
        elastic = 0.;
        yakumono_shrink = 0.;

        for c in carried {
            let adj = cur
                .last()
                .map_or(0.0, |prev| atom_pair_adjustment_pt(spacing, prev, &c));
            let c_shrink = cur
                .last()
                .map_or(0.0, |prev| pair_interior_shrink_pt(spacing, prev, &c));
            let c_trim = line_start_trim(false, &cur, &c);
            elastic += adj.max(0.);
            yakumono_shrink += c_shrink;
            cursor_y += adj + (c.advance_pt - c_trim).max(0.0);
            cur.push(c);
        }
        // Trim leading ASCII space after wrap.
        if !(cur.is_empty()
            && atom.is_single_char
            && atom.first_char == ' '
            && matches!(atom.kind, VAtomKind::Rotated { .. }))
        {
            let adj = cur
                .last()
                .map_or(0.0, |prev| atom_pair_adjustment_pt(spacing, prev, &atom));
            let a_shrink = cur
                .last()
                .map_or(0.0, |prev| pair_interior_shrink_pt(spacing, prev, &atom));
            let a_trim = line_start_trim(false, &cur, &atom);
            elastic += adj.max(0.);
            yakumono_shrink += a_shrink;
            cursor_y += adj + (atom.advance_pt - a_trim).max(0.0);
            cur.push(atom);
        }
    }

    if !cur.is_empty() {
        if spacing.widow_chars >= 2
            && !lines.is_empty()
            && let Some((mut prev_atoms, prev_is_first, prev_indent, prev_forced)) = prev_line_atoms
            && !prev_forced
            && rebalance_vertical_widow_atoms(&mut prev_atoms, &mut cur, max_h, spacing)
        {
            let justify_target = opts.justify.then_some(max_h);
            let (new_prev, new_prev_langs) = finish_vertical_line(
                &prev_atoms,
                spacing,
                line_height_mult,
                prev_indent,
                if prev_is_first {
                    first_start_bracket_trim
                } else {
                    None
                },
                justify_target,
                max_h,
                fonts,
            );
            if let Some(last_line) = lines.last_mut() {
                *last_line = new_prev;
            }
            if let Some(last_langs) = line_langs.last_mut() {
                *last_langs = new_prev_langs;
            }
        }
        let is_first = lines.is_empty();
        let line_indent = effective_line_indent(is_first, &cur);
        let (line, r_langs) = finish_vertical_line(
            &cur,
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
        lines.push(line);
        line_langs.push(r_langs);
    }
    (lines, line_langs)
}

fn is_vertical_widow_trailing_punct(ch: char) -> bool {
    matches!(
        crate::ja::classify_jlreq_detailed(ch),
        crate::ja::JlreqDetailedClass::Period
            | crate::ja::JlreqDetailedClass::Comma
            | crate::ja::JlreqDetailedClass::ClosingBracket
    ) || matches!(ch, '.' | ',' | ')' | ']' | '}' | '’' | '”' | '"' | '\'')
}

fn count_vertical_content_atoms(atoms: &[VAtom]) -> usize {
    let mut non_ws: Vec<char> = atoms
        .iter()
        .filter(|a| !is_vertical_ascii_space(a) && !matches!(a.kind, VAtomKind::Break))
        .map(|a| a.first_char)
        .collect();
    while non_ws
        .last()
        .is_some_and(|&c| is_vertical_widow_trailing_punct(c))
    {
        non_ws.pop();
    }
    non_ws.len()
}

fn rebalance_vertical_widow_atoms(
    prev: &mut Vec<VAtom>,
    cur: &mut Vec<VAtom>,
    max_h: f32,
    spacing: VerticalSpacing,
) -> bool {
    if spacing.widow_chars < 2 || prev.is_empty() || cur.is_empty() {
        return false;
    }
    let min_chars = spacing.widow_chars as usize;
    let last_c = count_vertical_content_atoms(cur);
    if last_c == 0 || last_c >= min_chars {
        return false;
    }
    let need = min_chars - last_c;
    let prev_c = count_vertical_content_atoms(prev);
    if prev_c < min_chars + need {
        return false;
    }
    let cur_adv: f32 = cur.iter().map(|a| a.advance_pt).sum();
    let mut moved_adv = 0.0_f32;
    let mut moved_content = 0usize;
    let mut split_idx = None;
    for idx in (1..prev.len()).rev() {
        let a = &prev[idx];
        moved_adv += a.advance_pt;
        if !is_vertical_ascii_space(a) && !is_vertical_widow_trailing_punct(a.first_char) {
            moved_content += 1;
        }
        if moved_content < need {
            continue;
        }
        if moved_adv + cur_adv > max_h + 0.5 {
            break;
        }
        let left = &prev[idx - 1];
        if spacing.line_break != LineBreak::Anywhere
            && (is_kinsoku_no_start(a.first_char, spacing.line_break)
                || is_kinsoku_no_end(left.last_char)
                || is_inseparable_pair(left.last_char, a.first_char))
        {
            continue;
        }
        if count_vertical_content_atoms(&prev[..idx]) < min_chars {
            break;
        }
        split_idx = Some(idx);
        break;
    }
    let Some(idx) = split_idx else {
        return false;
    };
    let mut moved = prev.split_off(idx);
    while prev.last().is_some_and(is_vertical_ascii_space) {
        prev.pop();
    }
    moved.append(cur);
    *cur = moved;
    true
}

fn is_ideographic_end(a: &VAtom) -> bool {
    matches!(a.kind, VAtomKind::Upright { .. } | VAtomKind::Ruby { .. })
        && classify_jlreq(a.last_char) == JlreqCharClass::FullwidthIdeograph
}

fn is_ideographic_start(a: &VAtom) -> bool {
    matches!(a.kind, VAtomKind::Upright { .. } | VAtomKind::Ruby { .. })
        && classify_jlreq(a.first_char) == JlreqCharClass::FullwidthIdeograph
}

fn is_nonspace_latin_atom(a: &VAtom) -> bool {
    matches!(a.kind, VAtomKind::Rotated { .. } if a.first_char != ' ')
}

/// Compute JLREQ spacing adjustment between two adjacent vertical atoms:
/// - positive full/half space after divided punctuation (`！？`, JLREQ §3.1.7)
/// - negative compression between consecutive punctuation marks (約物詰め, JLREQ §3.1.4)
/// - positive quarter-ish space between CJK ideographs and rotated Latin (和欧間アキ, JLREQ §3.2.2).
fn atom_pair_adjustment_pt(spacing: VerticalSpacing, prev: &VAtom, next: &VAtom) -> f32 {
    let base_fs = prev.font_size_pt.min(next.font_size_pt);
    if matches!(prev.kind, VAtomKind::Upright { .. })
        && matches!(next.kind, VAtomKind::Upright { .. })
    {
        if spacing.space_all() {
            return 0.;
        }
        let div = jlreq_divided_punct_after_em(prev.last_char, next.first_char);
        if div > 0.0 {
            return div * base_fs;
        }
        let raw_adj = vertical_yakumono_kerning_em(prev.last_char, next.first_char) * base_fs;
        if raw_adj < 0.0 {
            // Residual advance normalization: when `vpal`/`vhal` already trimmed the mark
            // toward 0.5em, clamp compression so adjacent glyphs never collide.
            let residual = (prev.advance_pt - prev.font_size_pt * 0.5).max(0.0);
            return -(-raw_adj).min(residual);
        }
        return raw_adj;
    }
    if matches!(prev.kind, VAtomKind::Upright { .. })
        && is_nonspace_latin_atom(next)
        && !spacing.space_all()
    {
        let div = jlreq_divided_punct_after_em(prev.last_char, next.first_char);
        if div > 0.0 {
            return div * base_fs;
        }
    }
    if (is_ideographic_end(prev)
        && is_nonspace_latin_atom(next)
        && spacing.autospace.spaces_ideograph_and(next.first_char))
        || (is_nonspace_latin_atom(prev)
            && is_ideographic_start(next)
            && spacing.autospace.spaces_ideograph_and(prev.last_char))
    {
        return 0.25 * base_fs;
    }
    0.0
}

/// Built-in interior punctuation shrink budget between two adjacent upright atoms for JLREQ §3.8.2–§3.8.3.
fn pair_interior_shrink_pt(spacing: VerticalSpacing, prev: &VAtom, next: &VAtom) -> f32 {
    if spacing.space_all()
        || spacing.line_break != LineBreak::Strict
        || !matches!(prev.kind, VAtomKind::Upright { .. })
        || !matches!(next.kind, VAtomKind::Upright { .. })
    {
        return 0.0;
    }
    if atom_pair_adjustment_pt(spacing, prev, next) != 0.0 {
        return 0.0;
    }
    let (sa, sb) = jlreq_interior_shrink_em(prev.last_char, next.first_char);
    let prev_room = (prev.advance_pt - prev.font_size_pt * 0.5).max(0.0);
    let next_room = (next.advance_pt - next.font_size_pt * 0.5).max(0.0);
    (sa * prev.font_size_pt).min(prev_room) + (sb * next.font_size_pt).min(next_room)
}

type ShapedVerticalSegment = (FontId, String, Vec<ShapedGlyph>, f32);

pub(crate) fn combined_baseline(cell: f32, font_size: f32) -> f32 {
    cell * 0.5 + font_size * 0.35
}

#[allow(clippy::too_many_arguments)]
fn layout_vertical_leader_items(
    top_items: &[VerticalInlineItem],
    leader_item: &VerticalInlineItem,
    bottom_items: &[VerticalInlineItem],
    max_h: f32,
    spacing: VerticalSpacing,
    hanging: HangingPunctuation,
    line_height_mult: f32,
    opts: VerticalLayoutOptions,
    fonts: &FontBundle,
) -> Vec<VerticalShapedLine> {
    let (raw_leader, leader_paint, leader_bg_paint, leader_overprint, leader_step, _, _) =
        unwrap_prepress(leader_item);
    let VerticalInlineItem::Leader {
        pattern,
        font_size_pt,
        color,
        font_family,
    } = raw_leader
    else {
        return Vec::new();
    };

    let mut top_lines = layout_vertical_with_spacing(
        top_items,
        max_h,
        spacing,
        hanging,
        line_height_mult,
        opts,
        fonts,
    );
    let filtered_bottom: Vec<VerticalInlineItem> = bottom_items
        .iter()
        .filter(|it| !matches!(it, VerticalInlineItem::Leader { .. }))
        .cloned()
        .collect();
    let bottom_lines = layout_vertical_with_spacing(
        &filtered_bottom,
        max_h,
        spacing,
        hanging,
        line_height_mult,
        VerticalLayoutOptions::default(),
        fonts,
    );
    let Some(bottom_line) = bottom_lines.into_iter().next() else {
        return top_lines;
    };
    let bottom_h = bottom_line.inline_size_pt;

    if top_lines.is_empty() {
        top_lines.push(VerticalShapedLine {
            runs: Vec::new(),
            inline_size_pt: 0.0,
            line_pitch_pt: bottom_line.line_pitch_pt,
            has_ruby: false,
            footnote_calls: Vec::new(),
        });
    }

    let gap = max_h - top_lines.last().map_or(0.0, |l| l.inline_size_pt) - bottom_h;
    if gap < 10.0 {
        top_lines.push(VerticalShapedLine {
            runs: Vec::new(),
            inline_size_pt: 0.0,
            line_pitch_pt: bottom_line.line_pitch_pt,
            has_ruby: false,
            footnote_calls: Vec::new(),
        });
    }

    let Some(last) = top_lines.last_mut() else {
        return top_lines;
    };
    let pad = 4.0_f32;
    let top_used = last.inline_size_pt;
    let avail_leader = (max_h - top_used - bottom_h - pad * 2.0).max(0.0);

    let raw_unit = if pattern.is_empty() {
        "."
    } else {
        pattern.as_str()
    };
    let unit_str = crate::inline::truncate_str_bytes(raw_unit, 64);
    let unit_str = if unit_str.is_empty() { "." } else { unit_str };
    let raw_unit = VerticalInlineItem::Text {
        text: unit_str.to_owned(),
        font_size_pt: *font_size_pt,
        bold: false,
        mono: false,
        font_family: font_family.clone(),
        color: *color,
        orientation: TextOrientation::Mixed,
        emphasis: None,
        href: None,
        footnote_call: None,
        underline: false,
        line_through: false,
        inline_bg: None,
        letter_spacing_pt: 0.0,
    };
    let unit_item = if leader_paint.is_some()
        || leader_bg_paint.is_some()
        || leader_overprint != OverprintMode::Auto
        || leader_step.is_some()
    {
        VerticalInlineItem::PrepressWrapped {
            paint: leader_paint.cloned(),
            inline_bg_paint: leader_bg_paint.cloned(),
            overprint: leader_overprint,
            processing_step: leader_step.cloned(),
            inner: Box::new(raw_unit),
        }
    } else {
        raw_unit
    };
    let unit_lines = layout_vertical_with_spacing(
        &[unit_item],
        max_h.max(24.0),
        VerticalSpacing {
            line_break: LineBreak::Strict,
            spacing_trim: TextSpacingTrim::Normal,
            autospace: TextAutospace::Normal,
            text_wrap: TextWrap::Wrap,
            paragraph_start_bracket: ParagraphStartBracket::Auto,
            jidori_target_pt: None,
            widow_chars: 0,
        },
        HangingPunctuation::None,
        line_height_mult,
        VerticalLayoutOptions::default(),
        fonts,
    );
    if let Some(unit_line) = unit_lines.into_iter().next() {
        let unit_h = unit_line.inline_size_pt;
        let runs_per_rep = unit_line.runs.len().max(1);
        let max_repeats = (4096usize / runs_per_rep).max(1);
        let repeat_count =
            if avail_leader.is_finite() && avail_leader > 0.0 && unit_h.is_finite() && unit_h > 0.0
            {
                ((avail_leader / unit_h.max(1.0)).floor() as usize).min(max_repeats)
            } else {
                0
            };
        if repeat_count > 0 {
            let mut cursor_y = top_used + pad;
            for _ in 0..repeat_count {
                for run in &unit_line.runs {
                    let mut r = run.clone();
                    r.inline_offset_pt = cursor_y + run.inline_offset_pt;
                    last.runs.push(r);
                }
                cursor_y += unit_h.max(1.0);
            }
            last.line_pitch_pt = last.line_pitch_pt.max(unit_line.line_pitch_pt);
        }
    }

    let bottom_start = (max_h - bottom_h).max(top_used + pad);
    for mut run in bottom_line.runs {
        run.inline_offset_pt += bottom_start;
        last.runs.push(run);
    }
    last.footnote_calls.extend(bottom_line.footnote_calls);
    last.inline_size_pt = max_h.max(bottom_start + bottom_h);
    last.line_pitch_pt = last.line_pitch_pt.max(bottom_line.line_pitch_pt);
    last.has_ruby |= bottom_line.has_ruby;

    top_lines
}
