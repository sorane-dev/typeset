// SPDX-License-Identifier: MIT OR Apache-2.0

//! `@page` master selection, margin box resolution, `@footnote` geometry, and print marks.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::css::{
    MarginBoxType, PagePseudo, PageRule, RawDeclaration, Stylesheet,
    values::{
        ContentValue, PageSize, PageSizeSpec, eval_math_length_pt, parse_box_shorthand_4,
        parse_content_value, parse_length_percentage, parse_page_size, resolve_vars,
    },
};

fn parse_page_length_pt(val: &str, fs: f32, root_fs: f32) -> Option<f32> {
    parse_length_percentage(val)
        .and_then(|l| l.to_pt(fs, root_fs, None))
        .or_else(|| eval_math_length_pt(val, fs, root_fs))
}

use super::{
    properties::{extract_border_style_token, extract_color_token, parse_border_width_pt},
    types::{
        BorderStyle, PhysicalEdges, RunningFit, TextAlign, TextCombineUpright, TextOrientation,
        VerticalAlign, WritingMode,
    },
};

/// Resolved border stroke on a single edge of a `@page` margin box.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MarginBoxBorder {
    /// Stroke width in points (`pt`).
    pub width_pt: f32,
    /// Optional stroke color literal.
    pub color: Option<String>,
    /// Border stroke style (`solid`, `dashed`, `dotted`, `double`, `none`).
    pub style: BorderStyle,
}

/// Extended typography, padding, alignment, and border decorations for a `@page` margin box.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MarginBoxDecorations {
    /// Optional explicit font family list.
    pub font_family: Option<String>,
    /// Optional explicit italic style (`font-style: italic|oblique`).
    pub italic: Option<bool>,
    /// Optional explicit letter-spacing in points (`pt`).
    pub letter_spacing_pt: Option<f32>,
    /// Optional explicit text alignment overriding default slot alignment.
    pub text_align: Option<TextAlign>,
    /// Optional explicit vertical alignment within the margin box slot.
    pub vertical_align: Option<VerticalAlign>,
    /// Optional explicit writing mode (`writing-mode: horizontal-tb | vertical-rl | vertical-lr`).
    pub writing_mode: Option<WritingMode>,
    /// Optional explicit text orientation (`text-orientation: mixed | upright | sideways`).
    pub text_orientation: Option<TextOrientation>,
    /// Optional explicit tate-chu-yoko policy (`text-combine-upright: none | all | digits [N]`).
    pub text_combine_upright: Option<TextCombineUpright>,
    /// Physical padding in points (`pt`).
    pub padding_pt: PhysicalEdges<f32>,
    /// Optional top border stroke.
    pub border_top: Option<MarginBoxBorder>,
    /// Optional right border stroke.
    pub border_right: Option<MarginBoxBorder>,
    /// Optional bottom border stroke.
    pub border_bottom: Option<MarginBoxBorder>,
    /// Optional left border stroke.
    pub border_left: Option<MarginBoxBorder>,
    /// Running header overflow fit policy (`-sorane-running-fit` / `text-overflow: ellipsis`).
    #[serde(default)]
    pub running_fit: RunningFit,
}

impl Default for MarginBoxDecorations {
    fn default() -> Self {
        Self {
            font_family: None,
            italic: None,
            letter_spacing_pt: None,
            text_align: None,
            vertical_align: None,
            writing_mode: None,
            text_orientation: None,
            text_combine_upright: None,
            padding_pt: PhysicalEdges {
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            },
            border_top: None,
            border_right: None,
            border_bottom: None,
            border_left: None,
            running_fit: RunningFit::None,
        }
    }
}

impl MarginBoxDecorations {
    /// Return whether any margin-box border stroke is active.
    pub fn has_any_border(&self) -> bool {
        [
            &self.border_top,
            &self.border_right,
            &self.border_bottom,
            &self.border_left,
        ]
        .into_iter()
        .flatten()
        .any(|b| b.width_pt > 0.0 && b.style != BorderStyle::None)
    }
}

/// Resolved `@footnote` area geometry and separator rule for a page master.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedFootnoteArea {
    /// Space above the footnote area separator rule in points (`pt`).
    pub margin_top_pt: f32,
    /// Space between the separator rule and the first footnote line in points (`pt`).
    pub padding_top_pt: f32,
    /// Separator rule stroke width in points (`pt`).
    pub border_top_width_pt: f32,
    /// Optional separator rule color literal.
    pub border_top_color: Option<String>,
    /// Optional maximum block height of the footnote area in points (`pt`).
    pub max_height_pt: Option<f32>,
}

impl Default for ResolvedFootnoteArea {
    fn default() -> Self {
        Self {
            margin_top_pt: 8.0,
            padding_top_pt: 4.0,
            border_top_width_pt: 0.5,
            border_top_color: Some("#888888".to_owned()),
            max_height_pt: None,
        }
    }
}

/// Resolved margin box descriptor for a specific page master instance.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedMarginBox {
    /// Parsed `content` items for this margin box.
    pub content: ContentValue,
    /// Optional explicit font size in points (`pt`).
    pub font_size_pt: Option<f32>,
    /// Optional foreground color literal.
    pub color: Option<String>,
    /// Optional background fill behind the margin text.
    pub background_color: Option<String>,
    /// Optional explicit bold/normal weight.
    pub bold: Option<bool>,
}

/// Commercial print registration and trim marks configured by `@page { marks: ... }`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PageMarks {
    /// Draw corner trim/crop marks (`crop`).
    pub crop: bool,
    /// Draw 4-edge registration crosshairs (`cross`).
    pub cross: bool,
}

impl PageMarks {
    /// Return whether any print marks are enabled.
    pub fn any(self) -> bool {
        self.crop || self.cross
    }
}

/// Commercial print mark geometry convention.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarkStyle {
    /// Standard Western single-line crop marks + circular crosshairs.
    #[default]
    Western,
    /// Japanese double-line L-shaped corner tonbo (内トンボ + 外トンボ) and center tonbo (センタートンボ).
    Japanese,
}

impl MarkStyle {
    /// Helper for `serde(skip_serializing_if)` to preserve compact IR output for Western marks.
    pub fn is_western(&self) -> bool {
        matches!(self, Self::Western)
    }
}

/// Concrete resolved `@page` master for a given `(page_name, page_number, is_blank, rtl)`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedPageMaster {
    /// Physical page size in points (`pt`).
    pub size: PageSize,
    /// Physical page margins in points (`pt`).
    pub margin_pt: PhysicalEdges<f32>,
    /// Commercial print bleed allowance outside the trim box in points (`pt`).
    pub bleed_pt: f32,
    /// Commercial print crop/registration mark flags.
    pub marks: PageMarks,
    /// Commercial print mark geometry convention (Western vs. Japanese tonbo).
    #[serde(default, skip_serializing_if = "MarkStyle::is_western")]
    pub marks_style: MarkStyle,
    /// Optional `@page` background image (e.g. Base64 SVG watermark URI, raster image, or `linear-gradient(...)`).
    pub background_image: Option<String>,
    /// Optional `@page` solid background color (`background-color` or `background` shorthand).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    /// Optional `@page` `background-size` (e.g. `cover`, `contain`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_size: Option<String>,
    /// Optional `@page` `background-position` (e.g. `center`, `top left`, `50% 30%`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_position: Option<String>,
    /// Active margin boxes keyed deterministically by [`MarginBoxType`].
    pub margin_boxes: BTreeMap<MarginBoxType, ResolvedMarginBox>,
    /// Resolved `@footnote` area declarations, if any rule declared one.
    pub footnote_area: Option<Vec<RawDeclaration>>,
}

impl ResolvedPageMaster {
    /// Parse `@footnote` area geometry and separator rule declarations with sensible defaults.
    pub fn resolved_footnote_area(&self) -> ResolvedFootnoteArea {
        let mut area = ResolvedFootnoteArea::default();
        let Some(ref decls) = self.footnote_area else {
            return area;
        };
        for decl in decls {
            let val = decl.value.trim();
            match decl.name.as_str() {
                "margin" => {
                    if let Some([t, _, _, _]) = parse_box_shorthand_4(val)
                        && let Some(pt) = t.to_pt(10.0, 12.0, None)
                    {
                        area.margin_top_pt = pt.clamp(0.0, 1000.0);
                    }
                }
                "margin-top" | "margin-block-start" => {
                    if let Some(pt) = parse_page_length_pt(val, 10.0, 12.0) {
                        area.margin_top_pt = pt.clamp(0.0, 1000.0);
                    }
                }
                "padding" => {
                    if let Some([t, _, _, _]) = parse_box_shorthand_4(val)
                        && let Some(pt) = t.to_pt(10.0, 12.0, None)
                    {
                        area.padding_top_pt = pt.clamp(0.0, 1000.0);
                    }
                }
                "padding-top" | "padding-block-start" => {
                    if let Some(pt) = parse_page_length_pt(val, 10.0, 12.0) {
                        area.padding_top_pt = pt.clamp(0.0, 1000.0);
                    }
                }
                "border-top" | "border-block-start" | "border" => {
                    if let Some(pt) = parse_border_width_pt(val, 10.0, 12.0) {
                        area.border_top_width_pt = pt.clamp(0.0, 1000.0);
                    }
                    if let Some(col) = extract_color_token(val) {
                        area.border_top_color = Some(col);
                    }
                }
                "border-top-width" => {
                    if let Some(pt) = parse_border_width_pt(val, 10.0, 12.0) {
                        area.border_top_width_pt = pt.clamp(0.0, 1000.0);
                    }
                }
                "border-top-color" => {
                    area.border_top_color = Some(val.to_owned());
                }
                "max-height" | "max-block-size" => {
                    area.max_height_pt =
                        parse_page_length_pt(val, 10.0, 12.0).map(|pt| pt.clamp(0.0, 14_400.0));
                }
                _ => {}
            }
        }
        area
    }
}

/// Collection of parsed `@page` rules supporting CSS Paged Media master resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageMasterSet {
    /// All `@page` rules in source order.
    pub rules: Vec<PageRule>,
    /// Inherited `:root` / `html` custom properties visible inside `@page` declarations.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub root_custom_properties: BTreeMap<String, String>,
    /// Document root `font-size` in millipoints (`12_000` = `12.0pt`) for `@page` `rem` resolution.
    #[serde(skip)]
    root_font_size_milli_pt: u32,
}

impl Default for PageMasterSet {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            root_custom_properties: BTreeMap::new(),
            root_font_size_milli_pt: 12_000,
        }
    }
}

impl PageMasterSet {
    pub(crate) fn root_font_size_pt(&self) -> f32 {
        if self.root_font_size_milli_pt == 0 {
            12.0
        } else {
            self.root_font_size_milli_pt as f32 / 1000.0
        }
    }

    /// Construct a [`PageMasterSet`] from a parsed [`Stylesheet`].
    pub fn from_stylesheet(sheet: &Stylesheet) -> Self {
        Self::from_stylesheet_with_root_context(sheet, BTreeMap::new(), 12.0)
    }

    /// Construct a [`PageMasterSet`] with `:root` / `html` custom properties for `var()` resolution.
    pub fn from_stylesheet_with_root_vars(
        sheet: &Stylesheet,
        root_custom_properties: BTreeMap<String, String>,
    ) -> Self {
        Self::from_stylesheet_with_root_context(sheet, root_custom_properties, 12.0)
    }

    /// Construct a [`PageMasterSet`] with `:root` / `html` custom properties and resolved root
    /// `font-size` (`pt`) for `var()` and `rem` resolution inside `@page` rules.
    pub fn from_stylesheet_with_root_context(
        sheet: &Stylesheet,
        root_custom_properties: BTreeMap<String, String>,
        root_font_size_pt: f32,
    ) -> Self {
        let clamped_pt = if root_font_size_pt.is_finite() && root_font_size_pt > 0.0 {
            root_font_size_pt.clamp(0.5, 1000.0)
        } else {
            12.0
        };
        Self {
            rules: sheet.page_rules.clone(),
            root_custom_properties,
            root_font_size_milli_pt: (clamped_pt * 1000.0).round() as u32,
        }
    }

    /// Resolve the effective page master for the requested page instance.
    ///
    /// Under RTL progression (e.g. `vertical-rl`), odd pages are `:left` and even pages are `:right`.
    /// Under LTR progression, odd pages are `:right` and even pages are `:left`.
    pub fn resolve(
        &self,
        page_name: Option<&str>,
        page_number_1based: usize,
        is_blank: bool,
        rtl_progression: bool,
    ) -> ResolvedPageMaster {
        let is_first = page_number_1based == 1;
        let side = if rtl_progression {
            if page_number_1based % 2 == 1 {
                PagePseudo::Left
            } else {
                PagePseudo::Right
            }
        } else if page_number_1based % 2 == 1 {
            PagePseudo::Right
        } else {
            PagePseudo::Left
        };

        let mut matching: Vec<(usize, u8, u8, u8, &PageRule)> = self
            .rules
            .iter()
            .filter(|rule| {
                let name_ok = match (&rule.page_name, page_name) {
                    (None, _) => true,
                    (Some(rn), Some(pn)) => rn.eq_ignore_ascii_case(pn),
                    (Some(_), None) => false,
                };
                if !name_ok {
                    return false;
                }
                rule.pseudos.iter().all(|p| match p {
                    PagePseudo::First => is_first,
                    PagePseudo::Blank => is_blank,
                    PagePseudo::Left => side == PagePseudo::Left,
                    PagePseudo::Right => side == PagePseudo::Right,
                })
            })
            .map(|rule| {
                let has_name = u8::from(rule.page_name.is_some());
                let has_first_or_blank = u8::from(
                    rule.pseudos
                        .iter()
                        .any(|p| matches!(p, PagePseudo::First | PagePseudo::Blank)),
                );
                let has_side = u8::from(
                    rule.pseudos
                        .iter()
                        .any(|p| matches!(p, PagePseudo::Left | PagePseudo::Right)),
                );
                (
                    rule.source_order,
                    has_name,
                    has_first_or_blank,
                    has_side,
                    rule,
                )
            })
            .collect();

        matching.sort_by_key(|(order, has_name, has_fb, has_side, _)| {
            (*has_name, *has_fb, *has_side, *order)
        });

        let mut size = PageSize::A4;
        let default_v = 18.0 * 72.0 / 25.4;
        let default_h = 16.0 * 72.0 / 25.4;
        let mut margin_pt = PhysicalEdges {
            top: default_v,
            right: default_h,
            bottom: default_v,
            left: default_h,
        };
        let mut background_image = None;
        let mut background_color = None;
        let mut background_size = None;
        let mut background_position = None;
        let mut bleed_pt = 0.0_f32;
        let mut bleed_auto = false;
        let mut marks = PageMarks::default();
        let mut marks_style = MarkStyle::default();
        let mut margin_boxes: BTreeMap<MarginBoxType, ResolvedMarginBox> = BTreeMap::new();
        let mut footnote_area: Option<Vec<RawDeclaration>> = None;

        let mut page_vars = self.root_custom_properties.clone();
        for (_, _, _, _, rule) in &matching {
            for decl in &rule.declarations {
                if decl.name.starts_with("--") {
                    page_vars.insert(decl.name.clone(), decl.value.clone());
                }
            }
        }

        for (_, _, _, _, rule) in matching {
            for decl in &rule.declarations {
                if decl.name.starts_with("--") {
                    continue;
                }
                let val = resolve_vars(&decl.value, &page_vars);
                match decl.name.as_str() {
                    "size" => {
                        if let Some(spec) = parse_page_size(&val) {
                            match spec {
                                PageSizeSpec::Auto => {}
                                PageSizeSpec::OrientationOnly(o) => {
                                    size = size.with_orientation(o);
                                }
                                PageSizeSpec::Explicit {
                                    width_pt,
                                    height_pt,
                                } if width_pt.is_finite()
                                    && height_pt.is_finite()
                                    && width_pt > 0.0
                                    && height_pt > 0.0 =>
                                {
                                    size = PageSize {
                                        width_pt: width_pt.clamp(18.0, 14_400.0),
                                        height_pt: height_pt.clamp(18.0, 14_400.0),
                                    };
                                }
                                PageSizeSpec::Explicit { .. } => {}
                            }
                        }
                    }
                    "margin" => {
                        let root_fs = self.root_font_size_pt();
                        if let Some([t, r, b, l]) = parse_box_shorthand_4(&val) {
                            margin_pt = PhysicalEdges {
                                top: t
                                    .to_pt(root_fs, root_fs, None)
                                    .map(|p| p.clamp(-1000.0, 7200.0))
                                    .unwrap_or(margin_pt.top),
                                right: r
                                    .to_pt(root_fs, root_fs, None)
                                    .map(|p| p.clamp(-1000.0, 7200.0))
                                    .unwrap_or(margin_pt.right),
                                bottom: b
                                    .to_pt(root_fs, root_fs, None)
                                    .map(|p| p.clamp(-1000.0, 7200.0))
                                    .unwrap_or(margin_pt.bottom),
                                left: l
                                    .to_pt(root_fs, root_fs, None)
                                    .map(|p| p.clamp(-1000.0, 7200.0))
                                    .unwrap_or(margin_pt.left),
                            };
                        } else if let Some(pt) = parse_page_length_pt(&val, root_fs, root_fs) {
                            let pt = pt.clamp(-1000.0, 7200.0);
                            margin_pt = PhysicalEdges {
                                top: pt,
                                right: pt,
                                bottom: pt,
                                left: pt,
                            };
                        }
                    }
                    "margin-top" => {
                        if let Some(pt) = parse_page_length_pt(&val, 12.0, 12.0) {
                            margin_pt.top = pt.clamp(-1000.0, 7200.0);
                        }
                    }
                    "margin-right" => {
                        if let Some(pt) = parse_page_length_pt(&val, 12.0, 12.0) {
                            margin_pt.right = pt.clamp(-1000.0, 7200.0);
                        }
                    }
                    "margin-bottom" => {
                        if let Some(pt) = parse_page_length_pt(&val, 12.0, 12.0) {
                            margin_pt.bottom = pt.clamp(-1000.0, 7200.0);
                        }
                    }
                    "margin-left" => {
                        if let Some(pt) = parse_page_length_pt(&val, 12.0, 12.0) {
                            margin_pt.left = pt.clamp(-1000.0, 7200.0);
                        }
                    }
                    "bleed" => {
                        let v = val.trim();
                        if v.eq_ignore_ascii_case("auto") {
                            bleed_auto = true;
                        } else if let Some(pt) = parse_page_length_pt(v, 12.0, 12.0) {
                            bleed_auto = false;
                            bleed_pt = pt.clamp(0.0, 288.0);
                        }
                    }
                    "marks" => {
                        let mut next = PageMarks::default();
                        let mut saw_style_only = false;
                        for tok in val.split_ascii_whitespace() {
                            match tok.to_ascii_lowercase().as_str() {
                                "none" => {
                                    next = PageMarks::default();
                                    saw_style_only = false;
                                    break;
                                }
                                "crop" => next.crop = true,
                                "cross" => next.cross = true,
                                "japanese" | "japan" | "tonbo" => {
                                    marks_style = MarkStyle::Japanese;
                                    saw_style_only = true;
                                }
                                "western" => {
                                    marks_style = MarkStyle::Western;
                                }
                                _ => {}
                            }
                        }
                        if saw_style_only && !next.any() {
                            next.crop = true;
                            next.cross = true;
                        }
                        marks = next;
                    }
                    "-sorane-marks-style" | "marks-style" => {
                        match val.trim().to_ascii_lowercase().as_str() {
                            "japanese" | "japan" | "tonbo" => marks_style = MarkStyle::Japanese,
                            "western" | "standard" => marks_style = MarkStyle::Western,
                            _ => {}
                        }
                    }
                    "background-color" => {
                        let v = val.trim();
                        if v.is_empty()
                            || v.eq_ignore_ascii_case("none")
                            || v.eq_ignore_ascii_case("transparent")
                        {
                            background_color = None;
                        } else {
                            background_color = Some(v.to_owned());
                        }
                    }
                    "background-image" => {
                        let v = val.trim();
                        if v.is_empty() || v.eq_ignore_ascii_case("none") {
                            background_image = None;
                        } else {
                            background_image = Some(v.to_owned());
                        }
                    }
                    "background-size" => {
                        let v = val.trim();
                        if v.is_empty() || v.eq_ignore_ascii_case("auto") {
                            background_size = None;
                        } else {
                            background_size = Some(v.to_owned());
                        }
                    }
                    "background-position" => {
                        let v = val.trim();
                        if v.is_empty() {
                            background_position = None;
                        } else {
                            background_position = Some(v.to_owned());
                        }
                    }
                    "background" => {
                        let v = val.trim();
                        let lower = v.to_ascii_lowercase();
                        if v.is_empty() || matches!(lower.as_str(), "none" | "transparent") {
                            background_color = None;
                            background_image = None;
                        } else {
                            let has_img =
                                lower.contains("linear-gradient(") || lower.contains("url(");
                            if has_img {
                                background_image = Some(v.to_owned());
                            } else {
                                background_image = None;
                            }
                            if !lower.starts_with("linear-gradient(")
                                && let Some(col) = extract_color_token(v)
                            {
                                background_color = Some(col);
                            } else if !has_img {
                                background_color = Some(v.to_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }

            for mb in &rule.margin_boxes {
                let entry = margin_boxes
                    .entry(mb.box_type)
                    .or_insert_with(|| ResolvedMarginBox {
                        content: ContentValue::None,
                        font_size_pt: None,
                        color: None,
                        background_color: None,
                        bold: None,
                    });
                for decl in &mb.declarations {
                    let val = resolve_vars(&decl.value, &page_vars);
                    match decl.name.as_str() {
                        "content" => entry.content = parse_content_value(&val),
                        "font-size" => {
                            entry.font_size_pt = parse_page_length_pt(&val, 12.0, 12.0)
                                .filter(|&pt| pt > 0.0)
                                .map(|pt| pt.clamp(0.5, 1000.0));
                        }
                        "color" => entry.color = Some(val),
                        "background-color" => entry.background_color = Some(val),
                        "font-weight" => match val.trim() {
                            "bold" => entry.bold = Some(true),
                            "normal" => entry.bold = Some(false),
                            value => {
                                if let Ok(weight) = value.parse::<u16>() {
                                    entry.bold = Some(weight >= 600);
                                }
                            }
                        },
                        _ => {}
                    }
                }
            }

            if let Some(ref fn_decls) = rule.footnote_area {
                footnote_area
                    .get_or_insert_with(Vec::new)
                    .extend(fn_decls.iter().map(|d| RawDeclaration {
                        name: d.name.clone(),
                        value: resolve_vars(&d.value, &page_vars),
                        important: d.important,
                    }));
            }
        }

        if bleed_auto {
            bleed_pt = if marks.any() {
                match marks_style {
                    MarkStyle::Western => 6.0,
                    MarkStyle::Japanese => 3.0 * 72.0 / 25.4,
                }
            } else {
                0.0
            };
        }

        ResolvedPageMaster {
            size,
            margin_pt,
            bleed_pt,
            marks,
            marks_style,
            background_image,
            background_color,
            background_size,
            background_position,
            margin_boxes,
            footnote_area,
        }
    }

    /// Resolve extended typography, padding, alignment, and border decorations for every
    /// matching `@page` margin box without breaking [`ResolvedMarginBox`]'s stable v1 schema.
    pub fn resolve_margin_box_decorations(
        &self,
        page_name: Option<&str>,
        page_number_1based: usize,
        is_blank: bool,
        rtl_progression: bool,
    ) -> BTreeMap<MarginBoxType, MarginBoxDecorations> {
        let is_first = page_number_1based == 1;
        let side = if rtl_progression {
            if page_number_1based % 2 == 1 {
                PagePseudo::Left
            } else {
                PagePseudo::Right
            }
        } else if page_number_1based % 2 == 1 {
            PagePseudo::Right
        } else {
            PagePseudo::Left
        };

        let mut matching: Vec<(usize, u8, u8, u8, &PageRule)> = self
            .rules
            .iter()
            .filter(|rule| {
                let name_ok = match (&rule.page_name, page_name) {
                    (None, _) => true,
                    (Some(rn), Some(pn)) => rn.eq_ignore_ascii_case(pn),
                    (Some(_), None) => false,
                };
                if !name_ok {
                    return false;
                }
                rule.pseudos.iter().all(|p| match p {
                    PagePseudo::First => is_first,
                    PagePseudo::Blank => is_blank,
                    PagePseudo::Left => side == PagePseudo::Left,
                    PagePseudo::Right => side == PagePseudo::Right,
                })
            })
            .map(|rule| {
                let has_name = u8::from(rule.page_name.is_some());
                let has_first_or_blank = u8::from(
                    rule.pseudos
                        .iter()
                        .any(|p| matches!(p, PagePseudo::First | PagePseudo::Blank)),
                );
                let has_side = u8::from(
                    rule.pseudos
                        .iter()
                        .any(|p| matches!(p, PagePseudo::Left | PagePseudo::Right)),
                );
                (
                    rule.source_order,
                    has_name,
                    has_first_or_blank,
                    has_side,
                    rule,
                )
            })
            .collect();

        matching.sort_by_key(|(order, has_name, has_fb, has_side, _)| {
            (*has_name, *has_fb, *has_side, *order)
        });

        let mut page_vars = self.root_custom_properties.clone();
        for (_, _, _, _, rule) in &matching {
            for decl in &rule.declarations {
                if decl.name.starts_with("--") {
                    page_vars.insert(decl.name.clone(), decl.value.clone());
                }
            }
        }

        let parse_border_side = |val: &str, existing: Option<MarginBoxBorder>| -> MarginBoxBorder {
            let mut b = existing.unwrap_or(MarginBoxBorder {
                width_pt: 0.5,
                color: None,
                style: BorderStyle::Solid,
            });
            if let Some(bs) = extract_border_style_token(val) {
                b.style = bs;
                if bs == BorderStyle::None {
                    b.width_pt = 0.0;
                }
            }
            if let Some(pt) = parse_border_width_pt(val, 9.0, 12.0) {
                b.width_pt = pt.clamp(0.0, 1000.0);
            }
            if let Some(col) = extract_color_token(val) {
                b.color = Some(col);
            }
            b
        };

        let mut out: BTreeMap<MarginBoxType, MarginBoxDecorations> = BTreeMap::new();
        for (_, _, _, _, rule) in matching {
            for mb in &rule.margin_boxes {
                let entry = out.entry(mb.box_type).or_default();
                for decl in &mb.declarations {
                    let val = resolve_vars(&decl.value, &page_vars);
                    let trimmed = val.trim();
                    match decl.name.as_str() {
                        "font-family" if !trimmed.is_empty() => {
                            entry.font_family = Some(trimmed.to_owned());
                        }
                        "font-style" => match trimmed.to_ascii_lowercase().as_str() {
                            "italic" | "oblique" => entry.italic = Some(true),
                            "normal" => entry.italic = Some(false),
                            _ => {}
                        },
                        "letter-spacing" => {
                            if trimmed.eq_ignore_ascii_case("normal") {
                                entry.letter_spacing_pt = Some(0.0);
                            } else if let Some(pt) = parse_page_length_pt(trimmed, 9.0, 12.0)
                                && pt.is_finite()
                            {
                                entry.letter_spacing_pt = Some(pt.clamp(-4.0, 24.0));
                            }
                        }
                        "text-align" => match trimmed.to_ascii_lowercase().as_str() {
                            "left" | "start" => entry.text_align = Some(TextAlign::Left),
                            "center" => entry.text_align = Some(TextAlign::Center),
                            "right" | "end" => entry.text_align = Some(TextAlign::Right),
                            _ => {}
                        },
                        "vertical-align" => match trimmed.to_ascii_lowercase().as_str() {
                            "top" | "text-top" => entry.vertical_align = Some(VerticalAlign::Top),
                            "middle" => entry.vertical_align = Some(VerticalAlign::Middle),
                            "bottom" | "text-bottom" => {
                                entry.vertical_align = Some(VerticalAlign::Bottom);
                            }
                            "baseline" => entry.vertical_align = Some(VerticalAlign::Baseline),
                            _ => {}
                        },
                        "writing-mode" => match trimmed.to_ascii_lowercase().as_str() {
                            "horizontal-tb" => entry.writing_mode = Some(WritingMode::HorizontalTb),
                            "vertical-rl" => entry.writing_mode = Some(WritingMode::VerticalRl),
                            "vertical-lr" => entry.writing_mode = Some(WritingMode::VerticalLr),
                            _ => {}
                        },
                        "text-orientation" => match trimmed.to_ascii_lowercase().as_str() {
                            "mixed" => entry.text_orientation = Some(TextOrientation::Mixed),
                            "upright" => entry.text_orientation = Some(TextOrientation::Upright),
                            "sideways" | "sideways-right" => {
                                entry.text_orientation = Some(TextOrientation::Sideways);
                            }
                            _ => {}
                        },
                        "text-combine-upright" => {
                            let lower = trimmed.to_ascii_lowercase();
                            if lower == "all" {
                                entry.text_combine_upright = Some(TextCombineUpright::All);
                            } else if lower == "none" {
                                entry.text_combine_upright = Some(TextCombineUpright::None);
                            } else if let Some(rest) = lower.strip_prefix("digits") {
                                let n = rest
                                    .trim()
                                    .parse::<u8>()
                                    .ok()
                                    .map(|v| v.clamp(2, 4))
                                    .unwrap_or(2);
                                entry.text_combine_upright = Some(TextCombineUpright::Digits(n));
                            }
                        }
                        "padding" => {
                            let root_fs = self.root_font_size_pt();
                            if let Some([t, r, b, l]) = parse_box_shorthand_4(trimmed) {
                                entry.padding_pt = PhysicalEdges {
                                    top: t
                                        .to_pt(9.0, root_fs, None)
                                        .unwrap_or(0.0)
                                        .clamp(0.0, 1000.0),
                                    right: r
                                        .to_pt(9.0, root_fs, None)
                                        .unwrap_or(0.0)
                                        .clamp(0.0, 1000.0),
                                    bottom: b
                                        .to_pt(9.0, root_fs, None)
                                        .unwrap_or(0.0)
                                        .clamp(0.0, 1000.0),
                                    left: l
                                        .to_pt(9.0, root_fs, None)
                                        .unwrap_or(0.0)
                                        .clamp(0.0, 1000.0),
                                };
                            } else if let Some(pt) = parse_page_length_pt(trimmed, 9.0, root_fs) {
                                let p = pt.clamp(0.0, 1000.0);
                                entry.padding_pt = PhysicalEdges {
                                    top: p,
                                    right: p,
                                    bottom: p,
                                    left: p,
                                };
                            }
                        }
                        "padding-top" | "padding-block-start" => {
                            if let Some(pt) = parse_page_length_pt(trimmed, 9.0, 12.0) {
                                entry.padding_pt.top = pt.clamp(0.0, 1000.0);
                            }
                        }
                        "padding-right" | "padding-inline-end" => {
                            if let Some(pt) = parse_page_length_pt(trimmed, 9.0, 12.0) {
                                entry.padding_pt.right = pt.clamp(0.0, 1000.0);
                            }
                        }
                        "padding-bottom" | "padding-block-end" => {
                            if let Some(pt) = parse_page_length_pt(trimmed, 9.0, 12.0) {
                                entry.padding_pt.bottom = pt.clamp(0.0, 1000.0);
                            }
                        }
                        "padding-left" | "padding-inline-start" => {
                            if let Some(pt) = parse_page_length_pt(trimmed, 9.0, 12.0) {
                                entry.padding_pt.left = pt.clamp(0.0, 1000.0);
                            }
                        }
                        "border" => {
                            let parsed = parse_border_side(trimmed, None);
                            entry.border_top = Some(parsed.clone());
                            entry.border_right = Some(parsed.clone());
                            entry.border_bottom = Some(parsed.clone());
                            entry.border_left = Some(parsed);
                        }
                        "border-top" | "border-block-start" => {
                            entry.border_top =
                                Some(parse_border_side(trimmed, entry.border_top.take()));
                        }
                        "border-right" | "border-inline-end" => {
                            entry.border_right =
                                Some(parse_border_side(trimmed, entry.border_right.take()));
                        }
                        "border-bottom" | "border-block-end" => {
                            entry.border_bottom =
                                Some(parse_border_side(trimmed, entry.border_bottom.take()));
                        }
                        "border-left" | "border-inline-start" => {
                            entry.border_left =
                                Some(parse_border_side(trimmed, entry.border_left.take()));
                        }
                        "border-top-color" => {
                            entry
                                .border_top
                                .get_or_insert(MarginBoxBorder {
                                    width_pt: 0.5,
                                    color: None,
                                    style: BorderStyle::Solid,
                                })
                                .color = Some(trimmed.to_owned());
                        }
                        "border-bottom-color" => {
                            entry
                                .border_bottom
                                .get_or_insert(MarginBoxBorder {
                                    width_pt: 0.5,
                                    color: None,
                                    style: BorderStyle::Solid,
                                })
                                .color = Some(trimmed.to_owned());
                        }
                        "border-left-color" => {
                            entry
                                .border_left
                                .get_or_insert(MarginBoxBorder {
                                    width_pt: 0.5,
                                    color: None,
                                    style: BorderStyle::Solid,
                                })
                                .color = Some(trimmed.to_owned());
                        }
                        "border-right-color" => {
                            entry
                                .border_right
                                .get_or_insert(MarginBoxBorder {
                                    width_pt: 0.5,
                                    color: None,
                                    style: BorderStyle::Solid,
                                })
                                .color = Some(trimmed.to_owned());
                        }
                        "-sorane-running-fit" => {
                            if let Some(fit) = RunningFit::parse_css(trimmed) {
                                entry.running_fit = fit;
                            }
                        }
                        "text-overflow" => {
                            if trimmed.eq_ignore_ascii_case("ellipsis") {
                                entry.running_fit = RunningFit::Ellipsis;
                            } else if trimmed.eq_ignore_ascii_case("clip") {
                                entry.running_fit = RunningFit::None;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        out
    }
}
