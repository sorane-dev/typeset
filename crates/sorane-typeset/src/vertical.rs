// SPDX-License-Identifier: MIT OR Apache-2.0

//! Vertical (`vertical-rl`) inline layout engine with UAX #50 orientation, OpenType `vert` GSUB,
//! ruby annotations, tate-chu-yoko (`text-combine-upright: all`), emphasis marks (圏点),
//! JLREQ kinsoku shori, hanging punctuation, and IVS cluster preservation.

use serde::Serialize;

use crate::{
    box_tree::BoxId,
    font::{FontBundle, FontId, FontVariation, OpenTypeFeature, ShapedGlyph},
    inline::{ColorRgba, PaintColor},
    ja::{
        JlreqCharClass, VerticalOrientation, classify_jlreq, is_hanging_punctuation_end,
        is_inseparable_pair, is_jlreq_emphasis_exempt, is_jlreq_opening_bracket, is_kinsoku_no_end,
        is_kinsoku_no_start, is_uax50_transformed_rotated, iter_ivs_clusters,
        jlreq_divided_punct_after_em, jlreq_interior_shrink_em, ruby_overhang_limit_ruby_em,
        vertical_orientation, vertical_yakumono_kerning_em,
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

type UnwrappedVerticalItem<'a> = (
    &'a VerticalInlineItem,
    Option<&'a PaintColor>,
    Option<&'a PaintColor>,
    OverprintMode,
    Option<&'a ProcessingStep>,
    &'a [FontVariation],
    Option<&'a VerticalDecorationStyle>,
);

fn unwrap_prepress(mut item: &VerticalInlineItem) -> UnwrappedVerticalItem<'_> {
    let mut paint: Option<&PaintColor> = None;
    let mut inline_bg_paint: Option<&PaintColor> = None;
    let mut overprint = OverprintMode::Auto;
    let mut processing_step: Option<&ProcessingStep> = None;
    let mut font_variations: &[FontVariation] = &[];
    let mut decoration: Option<&VerticalDecorationStyle> = None;
    loop {
        match item {
            VerticalInlineItem::PrepressWrapped {
                paint: p,
                inline_bg_paint: bg,
                overprint: op,
                processing_step: ps,
                inner,
            } => {
                if paint.is_none() {
                    paint = p.as_ref();
                }
                if inline_bg_paint.is_none() {
                    inline_bg_paint = bg.as_ref();
                }
                if overprint == OverprintMode::Auto && *op != OverprintMode::Auto {
                    overprint = *op;
                }
                if processing_step.is_none() {
                    processing_step = ps.as_ref();
                }
                item = inner.as_ref();
            }
            VerticalInlineItem::VariationWrapped {
                font_variations: vars,
                inner,
            } => {
                if font_variations.is_empty() && !vars.is_empty() {
                    font_variations = vars.as_slice();
                }
                item = inner.as_ref();
            }
            VerticalInlineItem::DecorationWrapped {
                decoration: dec,
                inner,
            } => {
                if decoration.is_none() {
                    decoration = Some(dec);
                }
                item = inner.as_ref();
            }
            _ => break,
        }
    }
    (
        item,
        paint,
        inline_bg_paint,
        overprint,
        processing_step,
        font_variations,
        decoration,
    )
}

fn effective_vertical_cjk_features(
    base: &[OpenTypeFeature],
    trim: TextSpacingTrim,
) -> Vec<OpenTypeFeature> {
    let mut out = base.to_vec();
    match trim {
        TextSpacingTrim::SpaceAll => {
            for tag in [*b"vchw", *b"vhal", *b"vpal"] {
                if !out.iter().any(|f| f.tag == tag) {
                    out.push(OpenTypeFeature::new(tag, 0));
                }
            }
        }
        TextSpacingTrim::TrimAll => {
            if !out.iter().any(|f| f.tag == *b"vhal" || f.tag == *b"vpal") {
                out.push(OpenTypeFeature::new(*b"vhal", 1));
            }
            if !out.iter().any(|f| f.tag == *b"vkrn") {
                out.push(OpenTypeFeature::new(*b"vkrn", 1));
            }
        }
        _ => {
            if !out.iter().any(|f| f.tag == *b"vkrn") {
                out.push(OpenTypeFeature::new(*b"vkrn", 1));
            }
        }
    }
    crate::font::canonicalize_features(&out)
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

#[allow(clippy::too_many_arguments)]
fn build_vertical_ruby_atom(
    base: &str,
    ruby_text: &str,
    secondary: Option<(&str, RubyPosition)>,
    font_size_pt: f32,
    bold: bool,
    color: ColorRgba,
    ruby_position: RubyPosition,
    ruby_align: RubyAlign,
    href: Option<String>,
    fonts: &FontBundle,
) -> VAtom {
    let ruby_fs = (font_size_pt * 0.5).max(5.5);
    let (base_runs, base_h) = shape_vertical_segmented(base, font_size_pt, bold, false, fonts);
    let ruby_feat = [OpenTypeFeature::new(*b"ruby", 1)];
    let (ruby_runs, ruby_h) =
        shape_vertical_segmented_with_features(ruby_text, ruby_fs, false, false, &ruby_feat, fonts);
    let (secondary_ruby_position, secondary_ruby_runs, secondary_ruby_h) =
        if let Some((sec_text, sec_pos)) = secondary {
            let eff_sec_pos = if sec_pos == ruby_position {
                match ruby_position {
                    RubyPosition::Over => RubyPosition::Under,
                    RubyPosition::Under => RubyPosition::Over,
                }
            } else {
                sec_pos
            };
            let (sr, sh) = shape_vertical_segmented_with_features(
                sec_text, ruby_fs, false, false, &ruby_feat, fonts,
            );
            (Some(eff_sec_pos), sr, sh)
        } else {
            (None, Vec::new(), 0.0)
        };
    let slot_h = base_h
        .max(ruby_h)
        .max(secondary_ruby_h)
        .max(font_size_pt * 0.5);
    VAtom {
        kind: VAtomKind::Ruby {
            base_font_size_pt: font_size_pt,
            bold,
            color,
            ruby_position,
            ruby_align,
            href,
            base_text: base.to_owned(),
            ruby_text: ruby_text.to_owned(),
            base_runs,
            ruby_runs,
            base_h,
            ruby_h,
            secondary_ruby_position,
            secondary_ruby_runs,
            secondary_ruby_h,
        },
        first_char: base.chars().next().unwrap_or(' '),
        last_char: base.chars().last().unwrap_or(' '),
        advance_pt: slot_h,
        font_size_pt,
        is_single_char: false,
        has_side_annotation: true,
        has_ruby: true,
        lang: None,
        paint: None,
        inline_bg_paint: None,
        overprint: OverprintMode::Auto,
        processing_step: None,
        font_variations: Vec::new(),
        decoration: VerticalDecorationStyle::default(),
    }
}

fn split_vertical_ruby_atom(atom: &VAtom, fonts: &FontBundle) -> Option<Vec<VAtom>> {
    let VAtomKind::Ruby {
        base_font_size_pt,
        bold,
        color,
        ruby_position,
        ruby_align,
        href,
        base_text,
        ruby_text,
        secondary_ruby_position,
        ..
    } = &atom.kind
    else {
        return None;
    };
    if secondary_ruby_position.is_some() {
        return None;
    }
    let parts = crate::inline::split_group_ruby_graphemes(base_text, ruby_text);
    if parts.len() < 2 {
        return None;
    }
    Some(
        parts
            .into_iter()
            .map(|(sub_b, sub_r)| {
                let mut sub = build_vertical_ruby_atom(
                    &sub_b,
                    &sub_r,
                    None,
                    *base_font_size_pt,
                    *bold,
                    *color,
                    *ruby_position,
                    *ruby_align,
                    href.clone(),
                    fonts,
                );
                sub.lang = atom.lang.clone();
                sub.paint = atom.paint.clone();
                sub.inline_bg_paint = atom.inline_bg_paint.clone();
                sub.overprint = atom.overprint;
                sub.processing_step = atom.processing_step.clone();
                sub.font_variations = atom.font_variations.clone();
                sub.decoration = atom.decoration.clone();
                sub
            })
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_vertical_warichu_atoms(
    text: &str,
    font_size_pt: f32,
    bold: bool,
    color: ColorRgba,
    href: Option<String>,
    first_max_h: f32,
    next_max_h: f32,
    fonts: &FontBundle,
) -> Vec<VAtom> {
    let fs = (font_size_pt * 0.5).max(1.0);
    let first_cap = (first_max_h / fs).floor().max(1.0) as usize;
    let next_cap = (next_max_h / fs).floor().max(1.0) as usize;
    let boundaries: Vec<_> = icu_segmenter::GraphemeClusterSegmenter::new()
        .segment_str(text)
        .collect();
    let count = boundaries.len().saturating_sub(1);
    let legal = |idx: usize| {
        let (a, b) = text.split_at(boundaries[idx]);
        let (Some(l), Some(r)) = (a.chars().next_back(), b.chars().next()) else {
            return true;
        };
        !is_kinsoku_no_end(l)
            && !is_kinsoku_no_start(r, LineBreak::Strict)
            && !is_inseparable_pair(l, r)
    };
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut is_first = true;
    while start < count {
        let capacity = if is_first { first_cap } else { next_cap };
        let max_end = (start + 2 * capacity).min(count);
        let end = (start + 1..=max_end)
            .rev()
            .find(|&idx| legal(idx))
            .unwrap_or(max_end);
        let mid = start + (end - start).div_ceil(2);
        let split = ((start + 1).max(end.saturating_sub(capacity))
            ..=(start + capacity).min(end.saturating_sub(1)))
            .filter(|&idx| legal(idx))
            .min_by_key(|idx| idx.abs_diff(mid))
            .unwrap_or(mid);
        let mut advance = 0_f32;
        let columns = [start..split, split..end].map(|range| {
            let (runs, h) = shape_vertical_segmented(
                &text[boundaries[range.start]..boundaries[range.end]],
                fs,
                bold,
                false,
                fonts,
            );
            advance = advance.max(h);
            runs
        });
        let slice = &text[boundaries[start]..boundaries[end]];
        out.push(VAtom {
            kind: VAtomKind::Warichu {
                raw_text: slice.to_owned(),
                bold,
                columns,
                color,
                href: href.clone(),
            },
            first_char: slice.chars().next().unwrap_or(' '),
            last_char: slice.chars().next_back().unwrap_or(' '),
            advance_pt: advance,
            font_size_pt,
            is_single_char: false,
            has_side_annotation: false,
            has_ruby: false,
            lang: None,
            paint: None,
            inline_bg_paint: None,
            overprint: OverprintMode::Auto,
            processing_step: None,
            font_variations: Vec::new(),
            decoration: VerticalDecorationStyle::default(),
        });
        start = end;
        is_first = false;
    }
    out
}

fn split_vertical_warichu_atom(
    atom: &VAtom,
    rem_h: f32,
    max_h: f32,
    fonts: &FontBundle,
) -> Option<Vec<VAtom>> {
    let VAtomKind::Warichu {
        raw_text,
        bold,
        color,
        href,
        ..
    } = &atom.kind
    else {
        return None;
    };
    if rem_h < atom.font_size_pt {
        return None;
    }
    let mut chunks = build_vertical_warichu_atoms(
        raw_text,
        atom.font_size_pt,
        *bold,
        *color,
        href.clone(),
        rem_h,
        max_h,
        fonts,
    );
    if chunks.len() < 2 || chunks[0].advance_pt > rem_h + 0.5 {
        return None;
    }
    for sub in &mut chunks {
        sub.lang = atom.lang.clone();
        sub.paint = atom.paint.clone();
        sub.inline_bg_paint = atom.inline_bg_paint.clone();
        sub.overprint = atom.overprint;
        sub.processing_step = atom.processing_step.clone();
        sub.font_variations = atom.font_variations.clone();
        sub.decoration = atom.decoration.clone();
    }
    Some(chunks)
}

fn kanbun_unicode_fallback_char(ch: char) -> Option<char> {
    match ch {
        '\u{3190}' => Some('‐'),
        '\u{3191}' => Some('レ'),
        '\u{3192}' => Some('一'),
        '\u{3193}' => Some('二'),
        '\u{3194}' => Some('三'),
        '\u{3195}' => Some('四'),
        '\u{3196}' => Some('上'),
        '\u{3197}' => Some('中'),
        '\u{3198}' => Some('下'),
        '\u{3199}' => Some('甲'),
        '\u{319A}' => Some('乙'),
        '\u{319B}' => Some('丙'),
        '\u{319C}' => Some('丁'),
        '\u{319D}' => Some('天'),
        '\u{319E}' => Some('地'),
        '\u{319F}' => Some('人'),
        _ => None,
    }
}

fn resolve_kanbun_text(text: &str, bold: bool, fonts: &FontBundle) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(fb) = kanbun_unicode_fallback_char(ch) {
            let covered = fonts
                .select_font_for_char(ch, bold, false)
                .is_some_and(|fid| fonts.covers_char(fid, ch));
            out.push(if covered { ch } else { fb });
        } else {
            out.push(ch);
        }
    }
    out
}

fn build_kanbun_atom(
    kind: KanbunMarkKind,
    text: &str,
    base_font_size_pt: f32,
    bold: bool,
    color: ColorRgba,
    fonts: &FontBundle,
) -> VAtom {
    let resolved = resolve_kanbun_text(text.trim(), bold, fonts);
    let mark_fs = (base_font_size_pt * 0.45).max(4.5);
    let (runs, total_h) = shape_vertical_segmented(&resolved, mark_fs, bold, false, fonts);
    let advance_pt = match kind {
        KanbunMarkKind::Kaeriten => 0.0,
        KanbunMarkKind::Okurigana => {
            if total_h > base_font_size_pt * 0.55 {
                (total_h - base_font_size_pt * 0.45).max(0.0)
            } else {
                0.0
            }
        }
        KanbunMarkKind::Tateten => total_h.max(mark_fs * 0.65),
    };
    let first_char = resolved.chars().next().unwrap_or('レ');
    let last_char = resolved.chars().last().unwrap_or(first_char);
    VAtom {
        kind: VAtomKind::KanbunAnnotation {
            kind,
            base_font_size_pt,
            mark_font_size_pt: mark_fs,
            color,
            runs,
            total_h,
        },
        first_char,
        last_char,
        advance_pt,
        font_size_pt: base_font_size_pt,
        is_single_char: false,
        has_side_annotation: matches!(kind, KanbunMarkKind::Kaeriten | KanbunMarkKind::Okurigana),
        has_ruby: false,
        lang: None,
        paint: None,
        inline_bg_paint: None,
        overprint: OverprintMode::Auto,
        processing_step: None,
        font_variations: Vec::new(),
        decoration: VerticalDecorationStyle::default(),
    }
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

fn shape_vertical_segmented(
    text: &str,
    font_size_pt: f32,
    bold: bool,
    mono: bool,
    fonts: &FontBundle,
) -> (Vec<ShapedVerticalSegment>, f32) {
    shape_vertical_segmented_with_features(text, font_size_pt, bold, mono, &[], fonts)
}

fn shape_vertical_segmented_with_features(
    text: &str,
    font_size_pt: f32,
    bold: bool,
    mono: bool,
    features: &[OpenTypeFeature],
    fonts: &FontBundle,
) -> (Vec<ShapedVerticalSegment>, f32) {
    let clusters = iter_ivs_clusters(text);
    if clusters.is_empty() {
        return (Vec::new(), 0.0);
    }
    let mut runs = Vec::new();
    let mut total_h = 0.0_f32;
    let first = clusters[0];
    let mut cur_font = fonts
        .select_font_for_cluster(first.base, first.selector, bold, mono)
        .unwrap_or(FontId(0));
    let mut start = first.byte_start;
    for c in &clusters[1..] {
        let next_font = fonts
            .select_font_for_cluster(c.base, c.selector, bold, mono)
            .unwrap_or(cur_font);
        if next_font != cur_font {
            let slice = &text[start..c.byte_start];
            let shaped =
                fonts.shape_run_vertical_with_features(cur_font, slice, font_size_pt, features);
            total_h += shaped.advance_pt;
            runs.push((cur_font, slice.to_owned(), shaped.glyphs, shaped.advance_pt));
            cur_font = next_font;
            start = c.byte_start;
        }
    }
    let tail = &text[start..];
    if !tail.is_empty() {
        let shaped = fonts.shape_run_vertical_with_features(cur_font, tail, font_size_pt, features);
        total_h += shaped.advance_pt;
        runs.push((cur_font, tail.to_owned(), shaped.glyphs, shaped.advance_pt));
    }
    (runs, total_h)
}

/// Center the scaled horizontal face in the original vertical cell.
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

fn atomize_items(
    items: &[VerticalInlineItem],
    item_langs: &[Option<String>],
    fonts: &FontBundle,
    max_h: f32,
    spacing_trim: TextSpacingTrim,
) -> Vec<VAtom> {
    let mut out = Vec::new();
    for (item_idx, raw_item) in items.iter().enumerate() {
        let item_lang = item_langs.get(item_idx).and_then(|l| l.as_ref());
        let (item, item_paint, item_bg_paint, item_overprint, item_step, item_vars, item_dec) =
            unwrap_prepress(raw_item);
        let atom_start = out.len();
        match item {
            VerticalInlineItem::PrepressWrapped { .. }
            | VerticalInlineItem::VariationWrapped { .. }
            | VerticalInlineItem::DecorationWrapped { .. } => {}
            VerticalInlineItem::KanbunAnnotation {
                kind,
                text,
                font_size_pt,
                bold,
                color,
            } => {
                if !text.trim().is_empty() {
                    out.push(build_kanbun_atom(
                        *kind,
                        text,
                        *font_size_pt,
                        *bold,
                        *color,
                        fonts,
                    ));
                }
            }
            VerticalInlineItem::Warichu {
                text,
                font_size_pt,
                bold,
                color,
                href,
            } => {
                out.extend(build_vertical_warichu_atoms(
                    text,
                    *font_size_pt,
                    *bold,
                    *color,
                    href.clone(),
                    max_h,
                    max_h,
                    fonts,
                ));
            }
            VerticalInlineItem::Leader { .. } => {
                // Handled by `layout_vertical_leader_items` before atomization.
            }
            VerticalInlineItem::LineBreak => {
                out.push(VAtom {
                    kind: VAtomKind::Break,
                    first_char: '\n',
                    last_char: '\n',
                    advance_pt: 0.0,
                    font_size_pt: 0.0,
                    is_single_char: true,
                    has_side_annotation: false,
                    has_ruby: false,
                    lang: None,
                    paint: None,
                    inline_bg_paint: None,
                    overprint: OverprintMode::Auto,
                    processing_step: None,
                    font_variations: Vec::new(),
                    decoration: VerticalDecorationStyle::default(),
                });
            }
            VerticalInlineItem::TateChuYoko {
                text,
                font_size_pt,
                bold,
                color,
                emphasis,
                href,
            }
            | VerticalInlineItem::StyledTateChuYoko {
                text,
                font_size_pt,
                bold,
                color,
                emphasis,
                href,
                ..
            } => {
                let (family, mono, underline, line_through, inline_bg) = match item {
                    VerticalInlineItem::StyledTateChuYoko {
                        font_family,
                        mono,
                        underline,
                        line_through,
                        inline_bg,
                        ..
                    } => (
                        font_family.as_deref(),
                        *mono,
                        *underline,
                        *line_through,
                        *inline_bg,
                    ),
                    _ => (None, false, false, false, None),
                };
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let first_ch = trimmed.chars().next().unwrap_or('0');
                let last_ch = trimmed.chars().last().unwrap_or('0');
                let fid = fonts
                    .select_font_for_char_family(first_ch, family, *bold, false, mono)
                    .unwrap_or(FontId(0));
                let raw_shaped = fonts.shape_run(fid, trimmed, *font_size_pt);
                let max_w = *font_size_pt;
                let (eff_fs, shaped) =
                    if raw_shaped.advance_pt > max_w && raw_shaped.advance_pt > 0.0 {
                        let scaled = *font_size_pt * (max_w / raw_shaped.advance_pt);
                        (scaled, fonts.shape_run(fid, trimmed, scaled))
                    } else {
                        (*font_size_pt, raw_shaped)
                    };
                out.push(VAtom {
                    kind: VAtomKind::TateChuYoko {
                        text: trimmed.to_owned(),
                        font_id: fid,
                        eff_font_size_pt: eff_fs,
                        underline,
                        line_through,
                        inline_bg,
                        base_font_size_pt: *font_size_pt,
                        color: *color,
                        glyphs: shaped.glyphs,
                        horiz_advance_pt: shaped.advance_pt,
                        emphasis: *emphasis,
                        href: href.clone(),
                        footnote_call: None,
                        shoulder_offset_pt: 0.0,
                    },
                    first_char: first_ch,
                    last_char: last_ch,
                    advance_pt: *font_size_pt,
                    font_size_pt: *font_size_pt,
                    is_single_char: false,
                    has_side_annotation: emphasis.is_some(),
                    has_ruby: false,
                    lang: None,
                    paint: None,
                    inline_bg_paint: None,
                    overprint: OverprintMode::Auto,
                    processing_step: None,
                    font_variations: Vec::new(),
                    decoration: VerticalDecorationStyle::default(),
                });
            }
            VerticalInlineItem::Ruby {
                base,
                ruby_text,
                font_size_pt,
                bold,
                color,
                ruby_position,
                ruby_align,
                href,
            } => {
                if base.is_empty() {
                    continue;
                }
                out.push(build_vertical_ruby_atom(
                    base,
                    ruby_text,
                    None,
                    *font_size_pt,
                    *bold,
                    *color,
                    *ruby_position,
                    *ruby_align,
                    href.clone(),
                    fonts,
                ));
            }
            VerticalInlineItem::DoubleRuby {
                base,
                ruby_text,
                secondary_ruby_text,
                font_size_pt,
                bold,
                color,
                ruby_position,
                secondary_ruby_position,
                ruby_align,
                href,
            } => {
                if base.is_empty() {
                    continue;
                }
                let sec = if secondary_ruby_text.is_empty() {
                    None
                } else {
                    Some((secondary_ruby_text.as_str(), *secondary_ruby_position))
                };
                out.push(build_vertical_ruby_atom(
                    base,
                    ruby_text,
                    sec,
                    *font_size_pt,
                    *bold,
                    *color,
                    *ruby_position,
                    *ruby_align,
                    href.clone(),
                    fonts,
                ));
            }
            VerticalInlineItem::Text {
                text,
                font_size_pt,
                bold,
                mono,
                font_family,
                color,
                orientation,
                emphasis,
                href,
                footnote_call,
                underline,
                line_through,
                inline_bg,
                letter_spacing_pt,
            }
            | VerticalInlineItem::StyledText {
                text,
                font_size_pt,
                bold,
                mono,
                font_family,
                color,
                orientation,
                emphasis,
                href,
                footnote_call,
                underline,
                line_through,
                inline_bg,
                letter_spacing_pt,
                ..
            } => {
                // JLREQ §4.2.5 合印 (aijirushi): render short vertical footnote/sidenote call
                // labels (1–3 chars such as `1`, `1)`, `*1`, `※1`, `(1)`) upright as compact
                // right-shoulder TCY (肩付き) instead of 90°-rotated sideways ASCII.
                let trimmed_call = text.trim();
                if footnote_call.is_some()
                    && !trimmed_call.is_empty()
                    && trimmed_call.chars().count() <= 3
                {
                    let first_ch = trimmed_call.chars().next().unwrap_or('1');
                    let last_ch = trimmed_call.chars().last().unwrap_or('1');
                    let fid = fonts
                        .select_font_for_char_family(
                            first_ch,
                            font_family.as_deref(),
                            *bold,
                            false,
                            *mono,
                        )
                        .unwrap_or(FontId(0));
                    let raw_shaped = fonts.shape_run(fid, trimmed_call, *font_size_pt);
                    let max_w = (*font_size_pt * 1.25).max(7.5);
                    let (eff_fs, shaped) =
                        if raw_shaped.advance_pt > max_w && raw_shaped.advance_pt > 0.0 {
                            let scaled = (*font_size_pt * (max_w / raw_shaped.advance_pt)).max(4.5);
                            (scaled, fonts.shape_run(fid, trimmed_call, scaled))
                        } else {
                            (*font_size_pt, raw_shaped)
                        };
                    out.push(VAtom {
                        kind: VAtomKind::TateChuYoko {
                            text: trimmed_call.to_owned(),
                            font_id: fid,
                            eff_font_size_pt: eff_fs,
                            underline: *underline,
                            line_through: *line_through,
                            inline_bg: *inline_bg,
                            base_font_size_pt: *font_size_pt,
                            color: *color,
                            glyphs: shaped.glyphs,
                            horiz_advance_pt: shaped.advance_pt,
                            emphasis: None,
                            href: href.clone(),
                            footnote_call: *footnote_call,
                            shoulder_offset_pt: *font_size_pt * 0.65,
                        },
                        first_char: first_ch,
                        last_char: last_ch,
                        advance_pt: *font_size_pt,
                        font_size_pt: *font_size_pt,
                        is_single_char: false,
                        has_side_annotation: false,
                        has_ruby: false,
                        lang: None,
                        paint: None,
                        inline_bg_paint: None,
                        overprint: OverprintMode::Auto,
                        processing_step: None,
                        font_variations: item_vars.to_vec(),
                        decoration: VerticalDecorationStyle::default(),
                    });
                    if item_lang.is_some()
                        || item_paint.is_some()
                        || item_bg_paint.is_some()
                        || item_overprint != OverprintMode::Auto
                        || item_step.is_some()
                        || item_dec.is_some()
                    {
                        for atom in &mut out[atom_start..] {
                            if let Some(lang) = item_lang {
                                atom.lang = Some(lang.clone());
                            }
                            if let Some(p) = item_paint {
                                atom.paint = Some(p.clone());
                            }
                            if let Some(bg) = item_bg_paint {
                                atom.inline_bg_paint = Some(bg.clone());
                            }
                            if item_overprint != OverprintMode::Auto {
                                atom.overprint = item_overprint;
                            }
                            if let Some(ps) = item_step {
                                atom.processing_step = Some(ps.clone());
                            }
                            if let Some(dec) = item_dec {
                                atom.decoration = dec.clone();
                            }
                        }
                    }
                    continue;
                }
                let raw_font_features: &[OpenTypeFeature] = match item {
                    VerticalInlineItem::StyledText { font_features, .. } => {
                        font_features.as_slice()
                    }
                    _ => &[],
                };
                let eff_vert_features =
                    effective_vertical_cjk_features(raw_font_features, spacing_trim);
                let clusters = iter_ivs_clusters(text);
                let mut i = 0usize;
                while i < clusters.len() {
                    let c = clusters[i];
                    if c.base == '\n' {
                        out.push(VAtom {
                            kind: VAtomKind::Break,
                            first_char: '\n',
                            last_char: '\n',
                            advance_pt: 0.0,
                            font_size_pt: *font_size_pt,
                            is_single_char: true,
                            has_side_annotation: false,
                            has_ruby: false,
                            lang: None,
                            paint: None,
                            inline_bg_paint: None,
                            overprint: OverprintMode::Auto,
                            processing_step: None,
                            font_variations: Vec::new(),
                            decoration: VerticalDecorationStyle::default(),
                        });
                        i += 1;
                        continue;
                    }
                    if c.base == '\r' {
                        i += 1;
                        continue;
                    }
                    if matches!(c.base, '\u{3190}'..='\u{319F}') {
                        let k_kind = if c.base == '\u{3190}' {
                            KanbunMarkKind::Tateten
                        } else {
                            KanbunMarkKind::Kaeriten
                        };
                        out.push(build_kanbun_atom(
                            k_kind,
                            c.slice,
                            *font_size_pt,
                            *bold,
                            *color,
                            fonts,
                        ));
                        i += 1;
                        continue;
                    }
                    let orient = vertical_orientation(c.base, *orientation);
                    if orient == VerticalOrientation::Rotated {
                        if c.base.is_ascii_whitespace() {
                            let fid = fonts
                                .select_font_for_char_family(
                                    ' ',
                                    font_family.as_deref(),
                                    *bold,
                                    false,
                                    *mono,
                                )
                                .unwrap_or(FontId(0));
                            let eff_fs = fonts.effective_font_size(fid, *font_size_pt);
                            let shaped = fonts.shape_run_full_lang(
                                fid,
                                " ",
                                eff_fs,
                                false,
                                raw_font_features,
                                item_vars,
                                item_lang.map(String::as_str),
                            );
                            out.push(VAtom {
                                kind: VAtomKind::Rotated {
                                    text: " ".to_owned(),
                                    font_id: fid,
                                    font_size_pt: eff_fs,
                                    color: *color,
                                    glyphs: shaped.glyphs,
                                    href: href.clone(),
                                    footnote_call: *footnote_call,
                                    underline: *underline,
                                    line_through: *line_through,
                                    inline_bg: *inline_bg,
                                },
                                first_char: ' ',
                                last_char: ' ',
                                advance_pt: shaped.advance_pt.max(eff_fs * 0.25),
                                font_size_pt: *font_size_pt,
                                is_single_char: true,
                                has_side_annotation: false,
                                has_ruby: false,
                                lang: None,
                                paint: None,
                                inline_bg_paint: None,
                                overprint: OverprintMode::Auto,
                                processing_step: None,
                                font_variations: item_vars.to_vec(),
                                decoration: VerticalDecorationStyle::default(),
                            });
                            i += 1;
                            continue;
                        }
                        // Group contiguous non-whitespace rotated runs sharing the same font.
                        let fid = fonts
                            .select_font_for_cluster_family(
                                c.base,
                                c.selector,
                                font_family.as_deref(),
                                *bold,
                                false,
                                *mono,
                            )
                            .unwrap_or(FontId(0));
                        let start = c.byte_start;
                        let mut end = c.byte_end;
                        let first_ch = c.base;
                        let mut last_ch = c.base;
                        i += 1;
                        while i < clusters.len() {
                            let nc = clusters[i];
                            if nc.base.is_ascii_whitespace()
                                || nc.base == '\n'
                                || nc.base == '\r'
                                || vertical_orientation(nc.base, *orientation)
                                    != VerticalOrientation::Rotated
                            {
                                break;
                            }
                            let nfid = fonts
                                .select_font_for_cluster_family(
                                    nc.base,
                                    nc.selector,
                                    font_family.as_deref(),
                                    *bold,
                                    false,
                                    *mono,
                                )
                                .unwrap_or(fid);
                            if nfid != fid {
                                break;
                            }
                            end = nc.byte_end;
                            last_ch = nc.base;
                            i += 1;
                        }
                        let slice = &text[start..end];
                        let eff_fs = fonts.effective_font_size(fid, *font_size_pt);
                        let shaped = fonts.shape_run_full_lang(
                            fid,
                            slice,
                            eff_fs,
                            false,
                            raw_font_features,
                            item_vars,
                            item_lang.map(String::as_str),
                        );
                        out.push(VAtom {
                            kind: VAtomKind::Rotated {
                                text: slice.to_owned(),
                                font_id: fid,
                                font_size_pt: eff_fs,
                                color: *color,
                                glyphs: shaped.glyphs,
                                href: href.clone(),
                                footnote_call: *footnote_call,
                                underline: *underline,
                                line_through: *line_through,
                                inline_bg: *inline_bg,
                            },
                            first_char: first_ch,
                            last_char: last_ch,
                            advance_pt: shaped.advance_pt,
                            font_size_pt: *font_size_pt,
                            is_single_char: slice.chars().count() == 1,
                            has_side_annotation: false,
                            has_ruby: false,
                            lang: None,
                            paint: None,
                            inline_bg_paint: None,
                            overprint: OverprintMode::Auto,
                            processing_step: None,
                            font_variations: item_vars.to_vec(),
                            decoration: VerticalDecorationStyle::default(),
                        });
                    } else {
                        let fid = fonts
                            .select_font_for_cluster_family(
                                c.base,
                                c.selector,
                                font_family.as_deref(),
                                *bold,
                                false,
                                *mono,
                            )
                            .unwrap_or(FontId(0));
                        let eff_fs = fonts.effective_font_size(fid, *font_size_pt);
                        // UAX #50 `Tr` fallback: when a Transformed-Rotated character (e.g. brackets,
                        // dashes, prolonged sound mark) lacks a `vert` GSUB substitution in `fid`,
                        // rotate the horizontal glyph 90° clockwise centered in the vertical column.
                        if orient == VerticalOrientation::TransformedUpright
                            && is_uax50_transformed_rotated(c.base)
                            && !fonts.has_vert_substitution(fid, c.base)
                        {
                            let shaped = fonts.shape_run_full_lang(
                                fid,
                                c.slice,
                                eff_fs,
                                false,
                                raw_font_features,
                                item_vars,
                                item_lang.map(String::as_str),
                            );
                            let adv = if letter_spacing_pt.abs() > 0.001 {
                                (shaped.advance_pt + *letter_spacing_pt).max(0.0)
                            } else {
                                shaped.advance_pt
                            };
                            out.push(VAtom {
                                kind: VAtomKind::Rotated {
                                    text: c.slice.to_owned(),
                                    font_id: fid,
                                    font_size_pt: eff_fs,
                                    color: *color,
                                    glyphs: shaped.glyphs,
                                    href: href.clone(),
                                    footnote_call: *footnote_call,
                                    underline: *underline,
                                    line_through: *line_through,
                                    inline_bg: *inline_bg,
                                },
                                first_char: c.base,
                                last_char: c.base,
                                advance_pt: adv.max(eff_fs * 0.5),
                                font_size_pt: *font_size_pt,
                                is_single_char: true,
                                has_side_annotation: false,
                                has_ruby: false,
                                lang: None,
                                paint: None,
                                inline_bg_paint: None,
                                overprint: OverprintMode::Auto,
                                processing_step: None,
                                font_variations: item_vars.to_vec(),
                                decoration: VerticalDecorationStyle::default(),
                            });
                            i += 1;
                            continue;
                        }
                        let shaped = fonts.shape_run_vertical_full_lang(
                            fid,
                            c.slice,
                            eff_fs,
                            &eff_vert_features,
                            item_vars,
                            item_lang.map(String::as_str),
                        );
                        let adv = if letter_spacing_pt.abs() > 0.001 {
                            (shaped.advance_pt + *letter_spacing_pt).max(0.0)
                        } else {
                            shaped.advance_pt
                        };
                        let emphasis = emphasis.filter(|_| !is_jlreq_emphasis_exempt(c.base));
                        out.push(VAtom {
                            kind: VAtomKind::Upright {
                                text: c.slice.to_owned(),
                                font_id: fid,
                                font_size_pt: eff_fs,
                                font_features: eff_vert_features.clone(),
                                color: *color,
                                emphasis,
                                href: href.clone(),
                                footnote_call: *footnote_call,
                                underline: *underline,
                                line_through: *line_through,
                                inline_bg: *inline_bg,
                                letter_spacing_pt: *letter_spacing_pt,
                            },
                            first_char: c.base,
                            last_char: c.base,
                            advance_pt: adv,
                            font_size_pt: *font_size_pt,
                            is_single_char: true,
                            has_side_annotation: emphasis.is_some(),
                            has_ruby: false,
                            lang: None,
                            paint: None,
                            inline_bg_paint: None,
                            overprint: OverprintMode::Auto,
                            processing_step: None,
                            font_variations: item_vars.to_vec(),
                            decoration: VerticalDecorationStyle::default(),
                        });
                        i += 1;
                    }
                }
            }
        }
        if item_lang.is_some()
            || item_paint.is_some()
            || item_bg_paint.is_some()
            || item_overprint != OverprintMode::Auto
            || item_step.is_some()
            || !item_vars.is_empty()
            || item_dec.is_some()
        {
            for atom in &mut out[atom_start..] {
                if let Some(lang) = item_lang {
                    atom.lang = Some(lang.clone());
                }
                if let Some(p) = item_paint {
                    atom.paint = Some(p.clone());
                }
                if let Some(bg) = item_bg_paint {
                    atom.inline_bg_paint = Some(bg.clone());
                }
                if item_overprint != OverprintMode::Auto {
                    atom.overprint = item_overprint;
                }
                if let Some(ps) = item_step {
                    atom.processing_step = Some(ps.clone());
                }
                if atom.font_variations.is_empty() && !item_vars.is_empty() {
                    atom.font_variations = item_vars.to_vec();
                }
                if let Some(dec) = item_dec {
                    atom.decoration = dec.clone();
                }
            }
        }
    }
    out
}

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
fn finish_vertical_line(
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

fn is_vertical_ascii_space(a: &VAtom) -> bool {
    a.is_single_char && a.first_char == ' ' && matches!(a.kind, VAtomKind::Rotated { .. })
}

#[allow(clippy::too_many_arguments)]
fn try_layout_vertical_optimal(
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
