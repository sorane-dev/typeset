// SPDX-License-Identifier: MIT OR Apache-2.0

//! CSS property value parsing and typed application onto [`ComputedStyle`].

use crate::{
    css::values::{
        LengthPercentage, eval_math_length_pt, parse_box_shorthand_2, parse_box_shorthand_4,
        parse_content_value, parse_counter_ops, parse_length_percentage, parse_string_set,
    },
    font::{
        OpenTypeFeature, canonicalize_features, parse_font_feature_settings,
        parse_font_variation_settings,
    },
};

use super::types::{
    AlignItemsStyle, BlendMode, BookmarkLevel, BookmarkState, BorderCollapse, BorderStyle,
    BoxDecorationBreak, BoxSizing, BreakInside, BreakValue, CaptionSide, ClearValue, ColumnFill,
    ColumnSpan, ComputedStyle, Direction, Display, FlexDirectionStyle, FlexWrapStyle, FloatValue,
    FontOpticalSizing, FootnoteDisplay, FootnotePolicy, HangingPunctuation, Hyphens,
    JustifyContentStyle, LineBreak, LineGrid, LineSnap, ListStylePosition, LogicalEdges,
    MarginTrim, ObjectFit, Overflow, OverflowWrap, PhysicalEdges, PositionValue, PrintColorAdjust,
    QuotesValue, RubyAlign, RubyMerge, RubyOverhang, RubyPosition, TableLayout, TextAlign,
    TextAlignLast, TextAutospace, TextCombineUpright, TextDecorationStyle, TextEmphasisPosition,
    TextOrientation, TextSpacingTrim, TextTransform, TextUnderlinePosition, TextWrap, UnicodeBidi,
    VerticalAlign, Visibility, WritingMode,
};

pub(super) fn resolve_font_size_pt(raw: &str, parent_pt: f32, root_pt: f32) -> Option<f32> {
    let t = raw.trim().to_ascii_lowercase();
    match t.as_str() {
        "xx-small" => Some(7.0),
        "x-small" => Some(8.0),
        "small" => Some(10.0),
        "medium" => Some(12.0),
        "large" => Some(14.0),
        "x-large" => Some(18.0),
        "xx-large" => Some(24.0),
        "smaller" => Some(parent_pt * 0.833),
        "larger" => Some(parent_pt * 1.2),
        _ => eval_math_length_pt(&t, parent_pt, root_pt)
            .or_else(|| parse_length_percentage(&t)?.to_pt(parent_pt, root_pt, Some(parent_pt))),
    }
}

fn resolve_rem(lp: LengthPercentage, root_fs: f32) -> LengthPercentage {
    match lp {
        LengthPercentage::Rem(v) => LengthPercentage::Pt(v * root_fs),
        other => other,
    }
}

fn parse_length_or_math(raw: &str, fs: f32, root_fs: f32) -> Option<LengthPercentage> {
    parse_length_percentage(raw)
        .map(|lp| resolve_rem(lp, root_fs))
        .or_else(|| eval_math_length_pt(raw, fs, root_fs).map(LengthPercentage::Pt))
}

pub(super) fn parse_writing_mode(raw: &str, fallback: WritingMode) -> WritingMode {
    match raw.trim().to_ascii_lowercase().as_str() {
        "horizontal-tb" => WritingMode::HorizontalTb,
        "vertical-rl" => WritingMode::VerticalRl,
        "vertical-lr" => WritingMode::VerticalLr,
        _ => fallback,
    }
}

fn map_physical_edges_to_logical<T: Copy>(
    wm: WritingMode,
    phys: PhysicalEdges<T>,
) -> LogicalEdges<T> {
    match wm {
        WritingMode::HorizontalTb => LogicalEdges {
            block_start: phys.top,
            block_end: phys.bottom,
            inline_start: phys.left,
            inline_end: phys.right,
        },
        WritingMode::VerticalRl => LogicalEdges {
            block_start: phys.right,
            block_end: phys.left,
            inline_start: phys.top,
            inline_end: phys.bottom,
        },
        WritingMode::VerticalLr => LogicalEdges {
            block_start: phys.left,
            block_end: phys.right,
            inline_start: phys.top,
            inline_end: phys.bottom,
        },
    }
}

fn set_physical_edge<T: Copy>(wm: WritingMode, edges: &mut LogicalEdges<T>, side: &str, val: T) {
    match (wm, side) {
        (WritingMode::HorizontalTb, "top")
        | (WritingMode::VerticalRl, "right")
        | (WritingMode::VerticalLr, "left") => edges.block_start = val,
        (WritingMode::HorizontalTb, "bottom")
        | (WritingMode::VerticalRl, "left")
        | (WritingMode::VerticalLr, "right") => edges.block_end = val,
        (WritingMode::HorizontalTb, "left")
        | (WritingMode::VerticalRl | WritingMode::VerticalLr, "top") => edges.inline_start = val,
        (WritingMode::HorizontalTb, "right")
        | (WritingMode::VerticalRl | WritingMode::VerticalLr, "bottom") => edges.inline_end = val,
        _ => {}
    }
}

pub(super) fn parse_border_width_pt(raw: &str, fs: f32, root_fs: f32) -> Option<f32> {
    for tok in raw.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        match lower.as_str() {
            "none" | "hidden" => return Some(0.0),
            "thin" => return Some(0.75),
            "medium" => return Some(1.5),
            "thick" => return Some(2.25),
            _ => {
                if let Some(pt) =
                    parse_length_percentage(&lower).and_then(|l| l.to_pt(fs, root_fs, None))
                {
                    return Some(pt);
                }
            }
        }
    }
    None
}

fn parse_break_value(raw: &str) -> BreakValue {
    match raw.trim().to_ascii_lowercase().as_str() {
        "page" | "always" => BreakValue::Page,
        "right" => BreakValue::Right,
        "left" => BreakValue::Left,
        "recto" => BreakValue::Recto,
        "verso" => BreakValue::Verso,
        "column" => BreakValue::Column,
        "avoid" | "avoid-page" | "avoid-column" => BreakValue::Avoid,
        _ => BreakValue::Auto,
    }
}

pub(super) fn apply_property(
    style: &mut ComputedStyle,
    name: &str,
    val: &str,
    wm: WritingMode,
    fs: f32,
    root_fs: f32,
) {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return;
    }
    let _ = apply_display_and_table_property(style, name, trimmed, fs, root_fs)
        || apply_cjk_and_font_property(style, name, trimmed)
        || apply_text_and_visual_property(style, name, trimmed, fs, root_fs)
        || apply_sizing_and_spacing_property(style, name, trimmed, wm, fs, root_fs)
        || apply_border_and_background_property(style, name, trimmed, wm, fs, root_fs)
        || apply_paged_and_layout_property(style, name, trimmed, fs, root_fs)
        || apply_sorane_extension_property(style, name, trimmed);
}

fn apply_display_and_table_property(
    style: &mut ComputedStyle,
    name: &str,
    trimmed: &str,
    fs: f32,
    root_fs: f32,
) -> bool {
    match name {
        "display" => {
            style.display = match trimmed.to_ascii_lowercase().as_str() {
                "block" => Display::Block,
                "inline" => Display::Inline,
                "inline-block" => Display::InlineBlock,
                "list-item" => Display::ListItem,
                "table" => Display::Table,
                "table-header-group" => Display::TableHeaderGroup,
                "table-row-group" => Display::TableRowGroup,
                "table-footer-group" => Display::TableFooterGroup,
                "table-row" => Display::TableRow,
                "table-cell" => Display::TableCell,
                "table-caption" => Display::TableCaption,
                "table-column-group" | "table-column" => Display::Inline,
                "flex" | "inline-flex" => Display::Flex,
                "grid" | "inline-grid" => Display::Grid,
                "ruby" => Display::Ruby,
                "ruby-base" => Display::RubyBase,
                "ruby-text" => Display::RubyText,
                "none" => Display::None,
                _ => style.display,
            };
        }
        "caption-side" => {
            style.inherited_ext_mut().caption_side = match trimmed.to_ascii_lowercase().as_str() {
                "bottom" | "block-end" => CaptionSide::Bottom,
                _ => CaptionSide::Top,
            };
        }
        "table-layout" => {
            style.local_ext_mut().table_layout = match trimmed.to_ascii_lowercase().as_str() {
                "fixed" => TableLayout::Fixed,
                _ => TableLayout::Auto,
            };
        }
        "border-collapse" => {
            style.inherited_ext_mut().border_collapse = match trimmed.to_ascii_lowercase().as_str()
            {
                "collapse" => BorderCollapse::Collapse,
                _ => BorderCollapse::Separate,
            };
        }
        "border-spacing" => {
            let mut vals = Vec::with_capacity(2);
            for tok in trimmed.split_ascii_whitespace().take(2) {
                if let Some(pt) =
                    parse_length_or_math(tok, fs, root_fs).and_then(|l| l.to_pt(fs, root_fs, None))
                    && pt.is_finite()
                {
                    vals.push(pt.clamp(0.0, 72.0));
                }
            }
            if let Some(&h) = vals.first() {
                let v = vals.get(1).copied().unwrap_or(h);
                style.inherited_ext_mut().border_spacing_pt = (h, v);
            }
        }
        "vertical-align" => {
            let val = match trimmed.to_ascii_lowercase().as_str() {
                "top" | "text-top" => Some(VerticalAlign::Top),
                "middle" => Some(VerticalAlign::Middle),
                "bottom" | "text-bottom" => Some(VerticalAlign::Bottom),
                "baseline" => Some(VerticalAlign::Baseline),
                _ => None,
            };
            if let Some(v) = val {
                style.local_ext_mut().vertical_align = v;
            }
        }
        "text-transform" => {
            let val = match trimmed.to_ascii_lowercase().as_str() {
                "uppercase" => Some(TextTransform::Uppercase),
                "lowercase" => Some(TextTransform::Lowercase),
                "capitalize" => Some(TextTransform::Capitalize),
                "full-width" => Some(TextTransform::FullWidth),
                "none" => Some(TextTransform::None),
                _ => None,
            };
            if let Some(v) = val {
                style.inherited_ext_mut().text_transform = v;
            }
        }
        "visibility" => {
            let val = match trimmed.to_ascii_lowercase().as_str() {
                "hidden" => Some(Visibility::Hidden),
                "collapse" => Some(Visibility::Collapse),
                "visible" => Some(Visibility::Visible),
                _ => None,
            };
            if let Some(v) = val {
                style.inherited_ext_mut().visibility = v;
            }
        }
        "aspect-ratio" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "auto" {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.aspect_ratio = None;
                }
            } else {
                let cleaned = lower
                    .split_ascii_whitespace()
                    .filter(|t| *t != "auto")
                    .collect::<Vec<_>>()
                    .join(" ");
                let parsed = if let Some((w_s, h_s)) = cleaned.split_once('/') {
                    match (w_s.trim().parse::<f32>(), h_s.trim().parse::<f32>()) {
                        (Ok(w), Ok(h)) if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 => {
                            Some(w / h)
                        }
                        _ => None,
                    }
                } else {
                    cleaned
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.0)
                };
                if let Some(r) = parsed {
                    style.local_ext_mut().aspect_ratio = Some(r.clamp(0.01, 100.0));
                }
            }
        }
        "quotes" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "none" {
                style.inherited_ext_mut().quotes = QuotesValue::None;
            } else if lower == "auto" {
                style.inherited_ext_mut().quotes = QuotesValue::Auto;
            } else {
                let mut parser = cssparser::Parser::new(trimmed);
                let mut strings = Vec::new();
                while !parser.is_exhausted() && strings.len() < 32 {
                    match parser.next() {
                        Ok(cssparser::Token::QuotedString(s)) => strings.push(s.to_string()),
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                if strings.len() >= 2 && strings.len().is_multiple_of(2) {
                    let pairs: Vec<(String, String)> = strings
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| (c[0].clone(), c[1].clone()))
                        .collect();
                    style.inherited_ext_mut().quotes = QuotesValue::Pairs(pairs);
                }
            }
        }
        _ => return false,
    }
    true
}

fn apply_cjk_and_font_property(style: &mut ComputedStyle, name: &str, trimmed: &str) -> bool {
    match name {
        "text-orientation" => {
            style.text_orientation = match trimmed.to_ascii_lowercase().as_str() {
                "upright" => TextOrientation::Upright,
                "sideways" => TextOrientation::Sideways,
                _ => TextOrientation::Mixed,
            };
        }
        "text-combine-upright" => {
            let lower = trimmed.to_ascii_lowercase();
            let mut parts = lower.split_ascii_whitespace();
            style.text_combine_upright = match (parts.next(), parts.next(), parts.next()) {
                (Some("all"), None, None) => TextCombineUpright::All,
                (Some("none"), None, None) => TextCombineUpright::None,
                (Some("digits"), limit, None) => match limit.unwrap_or("2").parse::<u8>() {
                    Ok(n @ 2..=4) => TextCombineUpright::Digits(n),
                    _ => style.text_combine_upright,
                },
                _ => style.text_combine_upright,
            };
        }
        "text-emphasis" | "-webkit-text-emphasis" => {
            let mut style_parts: Vec<&str> = Vec::new();
            let mut found_color: Option<&str> = None;
            for tok in split_css_top_level_tokens(trimmed) {
                let lower = tok.to_ascii_lowercase();
                let is_style_kw = matches!(
                    lower.as_str(),
                    "none"
                        | "filled"
                        | "open"
                        | "dot"
                        | "circle"
                        | "double-circle"
                        | "triangle"
                        | "sesame"
                ) || tok.starts_with('"')
                    || tok.starts_with('\'');
                if is_style_kw {
                    style_parts.push(tok);
                } else if crate::css::color::parse_css_paint_color(tok).is_some()
                    || lower == "currentcolor"
                {
                    found_color = Some(tok);
                } else {
                    style_parts.push(tok);
                }
            }
            if !style_parts.is_empty() {
                style.text_emphasis = Some(style_parts.join(" "));
            }
            if let Some(c) = found_color {
                if c.eq_ignore_ascii_case("currentcolor") {
                    style.inherited_ext_mut().text_emphasis_color = None;
                } else {
                    style.inherited_ext_mut().text_emphasis_color = Some(c.to_owned());
                }
            }
        }
        "text-emphasis-style" | "-webkit-text-emphasis-style" => {
            style.text_emphasis = Some(trimmed.to_owned());
        }
        "text-emphasis-color" | "-webkit-text-emphasis-color" => {
            if trimmed.eq_ignore_ascii_case("currentcolor") {
                style.inherited_ext_mut().text_emphasis_color = None;
            } else if crate::css::color::parse_css_paint_color(trimmed).is_some() {
                style.inherited_ext_mut().text_emphasis_color = Some(trimmed.to_owned());
            }
        }
        "text-emphasis-position" | "-webkit-text-emphasis-position" => {
            if let Some(pos) = TextEmphasisPosition::parse_css(trimmed) {
                style.inherited_ext_mut().text_emphasis_position = pos;
            }
        }
        "text-spacing-trim" => match trimmed.to_ascii_lowercase().as_str() {
            "space-all" => {
                style.text_spacing_trim = TextSpacingTrim::SpaceAll;
                style.space_all = true;
            }
            "space-first" => {
                style.text_spacing_trim = TextSpacingTrim::SpaceFirst;
                style.space_all = false;
            }
            "trim-start" => {
                style.text_spacing_trim = TextSpacingTrim::TrimStart;
                style.space_all = false;
            }
            "trim-all" => {
                style.text_spacing_trim = TextSpacingTrim::TrimAll;
                style.space_all = false;
            }
            "normal" => {
                style.text_spacing_trim = TextSpacingTrim::Normal;
                style.space_all = false;
            }
            _ => {}
        },
        "text-autospace" => {
            let lower = trimmed.to_ascii_lowercase();
            let mut has_alpha = false;
            let mut has_numeric = false;
            let mut matched = false;
            for tok in lower.split_ascii_whitespace() {
                match tok {
                    "normal" => {
                        style.text_autospace = TextAutospace::Normal;
                        matched = true;
                        has_alpha = false;
                        has_numeric = false;
                        break;
                    }
                    "no-autospace" => {
                        style.text_autospace = TextAutospace::NoAutospace;
                        matched = true;
                        has_alpha = false;
                        has_numeric = false;
                        break;
                    }
                    "ideograph-alpha" => {
                        has_alpha = true;
                        matched = true;
                    }
                    "ideograph-numeric" => {
                        has_numeric = true;
                        matched = true;
                    }
                    _ => {}
                }
            }
            if matched && (has_alpha || has_numeric) {
                style.text_autospace = match (has_alpha, has_numeric) {
                    (true, true) => TextAutospace::Normal,
                    (true, false) => TextAutospace::IdeographAlpha,
                    (false, true) => TextAutospace::IdeographNumeric,
                    (false, false) => style.text_autospace,
                };
            }
        }
        "text-wrap" | "text-wrap-style" => {
            style.text_wrap = match trimmed.to_ascii_lowercase().as_str() {
                "pretty" => TextWrap::Pretty,
                "balance" => TextWrap::Balance,
                "nowrap" => TextWrap::NoWrap,
                "wrap" | "auto" | "stable" => TextWrap::Wrap,
                _ => style.text_wrap,
            };
        }
        "line-break" => {
            style.line_break = match trimmed.to_ascii_lowercase().as_str() {
                "loose" => LineBreak::Loose,
                "normal" => LineBreak::Normal,
                "strict" => LineBreak::Strict,
                "anywhere" => LineBreak::Anywhere,
                _ => LineBreak::Auto,
            };
        }
        "hyphens" => {
            style.hyphens = match trimmed.to_ascii_lowercase().as_str() {
                "none" => Hyphens::None,
                "auto" => Hyphens::Auto,
                "manual" => Hyphens::Manual,
                _ => style.hyphens,
            };
        }
        "hanging-punctuation" => {
            let lower = trimmed.to_ascii_lowercase();
            let mut has_first = false;
            let mut has_last = false;
            let mut has_allow_end = false;
            let mut has_force_end = false;
            for tok in lower.split_ascii_whitespace() {
                match tok {
                    "none" => {
                        has_first = false;
                        has_last = false;
                        has_allow_end = false;
                        has_force_end = false;
                    }
                    "first" => has_first = true,
                    "last" => has_last = true,
                    "allow-end" => has_allow_end = true,
                    "force-end" => has_force_end = true,
                    _ => {}
                }
            }
            style.hanging_punctuation = match (has_first, has_force_end, has_allow_end, has_last) {
                (true, true, _, _) => HangingPunctuation::FirstForceEnd,
                (true, false, true, _) => HangingPunctuation::FirstAllowEnd,
                (true, false, false, true) => HangingPunctuation::FirstLast,
                (true, false, false, false) => HangingPunctuation::First,
                (false, true, _, _) => HangingPunctuation::ForceEnd,
                (false, false, true, _) => HangingPunctuation::AllowEnd,
                (false, false, false, true) => HangingPunctuation::Last,
                (false, false, false, false) => HangingPunctuation::None,
            };
        }
        "ruby-position" => {
            style.ruby_position = match trimmed.to_ascii_lowercase().as_str() {
                "under" => RubyPosition::Under,
                _ => RubyPosition::Over,
            };
        }
        "ruby-align" => {
            style.ruby_align = match trimmed.to_ascii_lowercase().as_str() {
                "start" => RubyAlign::Start,
                "center" => RubyAlign::Center,
                "space-between" => RubyAlign::SpaceBetween,
                _ => RubyAlign::SpaceAround,
            };
        }
        "ruby-overhang" => {
            if let Some(mode) = RubyOverhang::parse_css(trimmed) {
                style.inherited_ext_mut().ruby_overhang = mode;
            }
        }
        "ruby-merge" => {
            if let Some(mode) = RubyMerge::parse_css(trimmed) {
                style.inherited_ext_mut().ruby_merge = mode;
            }
        }
        "font-weight" => {
            let lower = trimmed.to_ascii_lowercase();
            style.font_weight = match lower.as_str() {
                "normal" => 400,
                "bold" => 700,
                _ => lower.parse::<u16>().unwrap_or(style.font_weight),
            };
        }
        "font-style" => style.font_style = trimmed.to_ascii_lowercase(),
        "font-family" => style.font_family = Some(trimmed.to_owned()),
        "font-feature-settings" => {
            style.font_feature_settings = parse_font_feature_settings(trimmed);
        }
        "font-variation-settings" => {
            style.font_variation_settings = parse_font_variation_settings(trimmed);
        }
        "font-optical-sizing" => {
            style.font_optical_sizing = match trimmed.to_ascii_lowercase().as_str() {
                "none" => FontOpticalSizing::None,
                _ => FontOpticalSizing::Auto,
            };
        }
        "direction" => {
            style.direction = match trimmed.to_ascii_lowercase().as_str() {
                "rtl" => Direction::Rtl,
                _ => Direction::Ltr,
            };
        }
        "unicode-bidi" => {
            style.unicode_bidi = match trimmed.to_ascii_lowercase().as_str() {
                "embed" => UnicodeBidi::Embed,
                "isolate" => UnicodeBidi::Isolate,
                "bidi-override" => UnicodeBidi::BidiOverride,
                "isolate-override" => UnicodeBidi::IsolateOverride,
                "plaintext" => UnicodeBidi::Plaintext,
                _ => UnicodeBidi::Normal,
            };
        }
        "font-variant" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "normal" {
                style.font_variant_features.clear();
            } else {
                apply_font_variant_tokens(&mut style.font_variant_features, &lower, None);
            }
        }
        "font-variant-ligatures" => {
            const TAGS: &[[u8; 4]] = &[*b"liga", *b"clig", *b"dlig", *b"hlig", *b"calt"];
            apply_font_variant_tokens(
                &mut style.font_variant_features,
                &trimmed.to_ascii_lowercase(),
                Some(TAGS),
            );
        }
        "font-variant-numeric" => {
            const TAGS: &[[u8; 4]] = &[
                *b"lnum", *b"onum", *b"pnum", *b"tnum", *b"frac", *b"afrc", *b"ordn", *b"zero",
            ];
            apply_font_variant_tokens(
                &mut style.font_variant_features,
                &trimmed.to_ascii_lowercase(),
                Some(TAGS),
            );
        }
        "font-variant-east-asian" => {
            const TAGS: &[[u8; 4]] = &[
                *b"jp78", *b"jp83", *b"jp90", *b"jp04", *b"smpl", *b"trad", *b"fwid", *b"pwid",
                *b"ruby",
            ];
            apply_font_variant_tokens(
                &mut style.font_variant_features,
                &trimmed.to_ascii_lowercase(),
                Some(TAGS),
            );
        }
        "font-variant-caps" => {
            const TAGS: &[[u8; 4]] = &[*b"smcp", *b"c2sc", *b"pcap", *b"c2pc", *b"unic", *b"titl"];
            apply_font_variant_tokens(
                &mut style.font_variant_features,
                &trimmed.to_ascii_lowercase(),
                Some(TAGS),
            );
        }
        _ => return false,
    }
    true
}

fn apply_text_and_visual_property(
    style: &mut ComputedStyle,
    name: &str,
    trimmed: &str,
    fs: f32,
    root_fs: f32,
) -> bool {
    match name {
        "line-height" => style.line_height = Some(trimmed.to_owned()),
        "text-align" => {
            style.text_align = match trimmed.to_ascii_lowercase().as_str() {
                "start" => TextAlign::Start,
                "end" => TextAlign::End,
                "left" => TextAlign::Left,
                "right" => TextAlign::Right,
                "center" => TextAlign::Center,
                "justify" => TextAlign::Justify,
                _ => style.text_align,
            };
        }
        "text-align-last" => {
            style.text_align_last = match trimmed.to_ascii_lowercase().as_str() {
                "start" => TextAlignLast::Start,
                "end" => TextAlignLast::End,
                "left" => TextAlignLast::Left,
                "right" => TextAlignLast::Right,
                "center" => TextAlignLast::Center,
                "justify" => TextAlignLast::Justify,
                _ => TextAlignLast::Auto,
            };
        }
        "text-decoration" | "text-decoration-line" => {
            let mut underline = false;
            let mut line_through = false;
            let mut reset = false;
            let is_shorthand = name == "text-decoration";
            let mut found_style: Option<TextDecorationStyle> = None;
            let mut found_color: Option<&str> = None;
            for tok in split_css_top_level_tokens(trimmed) {
                let lower = tok.to_ascii_lowercase();
                match lower.as_str() {
                    "none" => {
                        reset = true;
                        underline = false;
                        line_through = false;
                    }
                    "underline" => underline = true,
                    "line-through" => line_through = true,
                    _ if is_shorthand => {
                        if let Some(ds) = TextDecorationStyle::parse_css(tok) {
                            found_style = Some(ds);
                        } else if lower == "currentcolor"
                            || crate::css::color::parse_css_paint_color(tok).is_some()
                        {
                            found_color = Some(tok);
                        }
                    }
                    _ => {}
                }
            }
            if reset {
                style.text_decoration_underline = false;
                style.text_decoration_line_through = false;
                if is_shorthand && let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.text_decoration_style = None;
                    ext.text_decoration_color = None;
                }
            } else {
                if underline {
                    style.text_decoration_underline = true;
                }
                if line_through {
                    style.text_decoration_line_through = true;
                }
                if let Some(ds) = found_style {
                    style.local_ext_mut().text_decoration_style = Some(ds);
                }
                if let Some(c) = found_color {
                    if c.eq_ignore_ascii_case("currentcolor") {
                        if let Some(ext) = style.local_ext.as_deref_mut() {
                            ext.text_decoration_color = None;
                        }
                    } else {
                        style.local_ext_mut().text_decoration_color = Some(c.to_owned());
                    }
                }
            }
        }
        "text-decoration-style" => {
            if let Some(ds) = TextDecorationStyle::parse_css(trimmed) {
                style.local_ext_mut().text_decoration_style = Some(ds);
            }
        }
        "text-decoration-color" => {
            if trimmed.eq_ignore_ascii_case("currentcolor") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.text_decoration_color = None;
                }
            } else if crate::css::color::parse_css_paint_color(trimmed).is_some() {
                style.local_ext_mut().text_decoration_color = Some(trimmed.to_owned());
            }
        }
        "text-underline-position" => {
            if let Some(pos) = TextUnderlinePosition::parse_css(trimmed) {
                style.inherited_ext_mut().text_underline_position = pos;
            }
        }
        "text-underline-offset" => {
            if trimmed.eq_ignore_ascii_case("auto") {
                style.text_underline_offset_pt = None;
            } else if let Some(pt) =
                parse_length_percentage(trimmed).and_then(|l| l.to_pt(fs, root_fs, None))
                && pt.is_finite()
            {
                let lo = -(fs.abs() * 0.5);
                let hi = (fs.abs() * 2.0).max(lo);
                style.text_underline_offset_pt = Some(pt.clamp(lo, hi));
            }
        }
        "text-decoration-thickness" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "auto" | "from-font") {
                style.text_decoration_thickness_pt = None;
            } else if let Some(pt) =
                parse_length_percentage(trimmed).and_then(|l| l.to_pt(fs, root_fs, None))
                && pt.is_finite()
            {
                let hi = (fs.abs() * 0.5).max(0.1);
                style.text_decoration_thickness_pt = Some(pt.clamp(0.1, hi));
            }
        }
        "margin-trim" => {
            style.margin_trim = match trimmed.to_ascii_lowercase().as_str() {
                "block" => MarginTrim::Block,
                "block-start" => MarginTrim::BlockStart,
                "block-end" => MarginTrim::BlockEnd,
                _ => MarginTrim::None,
            };
        }
        "text-indent" => style.text_indent = parse_length_or_math(trimmed, fs, root_fs),
        "letter-spacing" => {
            if trimmed.eq_ignore_ascii_case("normal") {
                style.letter_spacing_pt = 0.0;
            } else if let Some(pt) =
                parse_length_or_math(trimmed, fs, root_fs).and_then(|l| l.to_pt(fs, root_fs, None))
                && pt.is_finite()
            {
                let lo = -(fs.abs() * 0.25);
                let hi = (fs.abs() * 2.0).max(lo);
                style.letter_spacing_pt = pt.clamp(lo, hi);
            }
        }
        "white-space" => style.white_space = trimmed.to_ascii_lowercase(),
        "object-fit" => {
            style.object_fit = match trimmed.to_ascii_lowercase().as_str() {
                "contain" => ObjectFit::Contain,
                "cover" => ObjectFit::Cover,
                "none" => ObjectFit::None,
                "scale-down" => ObjectFit::ScaleDown,
                _ => ObjectFit::Fill,
            };
        }
        "object-position" => {
            if !trimmed.is_empty() {
                style.local_ext_mut().object_position = Some(trimmed.to_owned());
            }
        }
        "opacity" => {
            let parsed = if let Some(pct) = trimmed.strip_suffix('%') {
                pct.trim().parse::<f32>().ok().map(|p| p / 100.0)
            } else {
                trimmed.parse::<f32>().ok()
            };
            if let Some(v) = parsed.filter(|v| v.is_finite()) {
                style.local_ext_mut().opacity = v.clamp(0.0, 1.0);
            }
        }
        "z-index" => {
            if trimmed.eq_ignore_ascii_case("auto") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.z_index = None;
                }
            } else if let Ok(z) = trimmed.parse::<i32>() {
                style.local_ext_mut().z_index = Some(z);
            }
        }
        "line-grid" => {
            let lower = trimmed.to_ascii_lowercase();
            match lower.as_str() {
                "create" => {
                    style.local_ext_mut().line_grid = LineGrid::Create;
                }
                "match-parent" => {
                    if let Some(ext) = style.local_ext.as_deref_mut() {
                        ext.line_grid = LineGrid::MatchParent;
                    }
                }
                _ => {}
            }
        }
        "line-snap" => {
            let snap = match trimmed.to_ascii_lowercase().as_str() {
                "none" => Some(LineSnap::None),
                "baseline" => Some(LineSnap::Baseline),
                "contain" => Some(LineSnap::Contain),
                _ => None,
            };
            if let Some(s) = snap {
                style.inherited_ext_mut().line_snap = Some(s);
            }
        }
        "overflow" => {
            let first = trimmed
                .split_ascii_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            match first.as_str() {
                "hidden" => style.local_ext_mut().overflow = Overflow::Hidden,
                "clip" => style.local_ext_mut().overflow = Overflow::Clip,
                "visible" | "auto" | "scroll" => {
                    if let Some(ext) = style.local_ext.as_deref_mut() {
                        ext.overflow = Overflow::Visible;
                    }
                }
                _ => {}
            }
        }
        "word-spacing" => {
            if trimmed.eq_ignore_ascii_case("normal") {
                style.inherited_ext_mut().word_spacing_pt = 0.0;
            } else if let Some(pt) = parse_length_or_math(trimmed, fs, root_fs)
                .and_then(|l| l.to_pt(fs, root_fs, None))
                .filter(|v| v.is_finite())
            {
                style.inherited_ext_mut().word_spacing_pt = pt.clamp(-fs, fs * 6.0);
            }
        }
        "box-shadow" => {
            if trimmed.eq_ignore_ascii_case("none") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.box_shadow = None;
                }
            } else if !trimmed.is_empty() {
                style.local_ext_mut().box_shadow = Some(trimmed.to_owned());
            }
        }
        "transform" => {
            if trimmed.eq_ignore_ascii_case("none") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.transform = None;
                }
            } else if !trimmed.is_empty() {
                style.local_ext_mut().transform = Some(trimmed.to_owned());
            }
        }
        "transform-origin" => {
            if !trimmed.is_empty() {
                style.local_ext_mut().transform_origin = Some(trimmed.to_owned());
            }
        }
        "bookmark-level" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "none" {
                style.local_ext_mut().bookmark_level = Some(BookmarkLevel::None);
            } else if let Ok(lvl) = lower.parse::<u8>()
                && (1..=6).contains(&lvl)
            {
                style.local_ext_mut().bookmark_level = Some(BookmarkLevel::Level(lvl));
            }
        }
        "bookmark-label" => {
            if trimmed.eq_ignore_ascii_case("none") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.bookmark_label = None;
                }
            } else if !trimmed.is_empty() {
                style.local_ext_mut().bookmark_label = Some(trimmed.to_owned());
            }
        }
        "bookmark-state" => {
            let state = match trimmed.to_ascii_lowercase().as_str() {
                "open" => Some(BookmarkState::Open),
                "closed" => Some(BookmarkState::Closed),
                _ => None,
            };
            if let Some(s) = state {
                style.local_ext_mut().bookmark_state = Some(s);
            }
        }
        "list-style-position" => {
            let pos = match trimmed.to_ascii_lowercase().as_str() {
                "inside" => Some(ListStylePosition::Inside),
                "outside" => Some(ListStylePosition::Outside),
                _ => None,
            };
            if let Some(p) = pos {
                style.inherited_ext_mut().list_style_position = p;
            }
        }
        "column-width" => {
            if trimmed.eq_ignore_ascii_case("auto") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.column_width_pt = None;
                }
            } else if let Some(pt) = parse_length_or_math(trimmed, fs, root_fs)
                .and_then(|l| l.to_pt(fs, root_fs, None))
                .filter(|v| v.is_finite() && *v >= 24.0)
            {
                style.local_ext_mut().column_width_pt = Some(pt);
            }
        }
        "mix-blend-mode" => {
            if let Some(bm) = BlendMode::parse_css(trimmed) {
                if bm == BlendMode::Normal {
                    if let Some(ext) = style.local_ext.as_deref_mut() {
                        ext.mix_blend_mode = BlendMode::Normal;
                    }
                } else {
                    style.local_ext_mut().mix_blend_mode = bm;
                }
            }
        }
        "clip-path" => {
            if trimmed.eq_ignore_ascii_case("none") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.clip_path = None;
                }
            } else if !trimmed.is_empty() {
                style.local_ext_mut().clip_path = Some(trimmed.to_owned());
            }
        }
        "text-shadow" => {
            if trimmed.eq_ignore_ascii_case("none") {
                style.inherited_ext_mut().text_shadow = None;
            } else if !trimmed.is_empty() {
                style.inherited_ext_mut().text_shadow = Some(trimmed.to_owned());
            }
        }
        "color" => style.color = Some(trimmed.to_owned()),
        "print-color-adjust" | "-webkit-print-color-adjust" | "color-adjust" => {
            if let Some(mode) = PrintColorAdjust::parse_css(trimmed) {
                style.inherited_ext_mut().print_color_adjust = mode;
            }
        }

        _ => return false,
    }
    true
}

fn apply_sizing_and_spacing_property(
    style: &mut ComputedStyle,
    name: &str,
    trimmed: &str,
    wm: WritingMode,
    fs: f32,
    root_fs: f32,
) -> bool {
    match name {
        "box-sizing" => {
            if let Some(bs) = BoxSizing::parse_css(trimmed) {
                if bs == BoxSizing::BorderBox {
                    if let Some(ext) = style.local_ext.as_deref_mut() {
                        ext.box_sizing = BoxSizing::BorderBox;
                    }
                } else {
                    style.local_ext_mut().box_sizing = bs;
                }
            }
        }
        // Logical & physical sizing normalized to logical axes using resolved `wm`
        "inline-size" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.inline_size = v;
            }
        }
        "block-size" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.block_size = v;
            }
        }
        "width" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.block_size = v;
                } else {
                    style.inline_size = v;
                }
            }
        }
        "height" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.inline_size = v;
                } else {
                    style.block_size = v;
                }
            }
        }
        "min-inline-size" => style.min_inline_size = parse_length_or_math(trimmed, fs, root_fs),
        "max-inline-size" => style.max_inline_size = parse_length_or_math(trimmed, fs, root_fs),
        "min-block-size" => style.min_block_size = parse_length_or_math(trimmed, fs, root_fs),
        "max-block-size" => style.max_block_size = parse_length_or_math(trimmed, fs, root_fs),
        "min-width" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.min_block_size = Some(v);
                } else {
                    style.min_inline_size = Some(v);
                }
            }
        }
        "max-width" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.max_block_size = Some(v);
                } else {
                    style.max_inline_size = Some(v);
                }
            }
        }
        "min-height" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.min_inline_size = Some(v);
                } else {
                    style.min_block_size = Some(v);
                }
            }
        }
        "max-height" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                if wm.is_vertical() {
                    style.max_inline_size = Some(v);
                } else {
                    style.max_block_size = Some(v);
                }
            }
        }

        // Logical & physical margins
        "margin" => {
            if let Some([t, r, b, l]) = parse_box_shorthand_4(trimmed) {
                style.margin = map_physical_edges_to_logical(
                    wm,
                    PhysicalEdges {
                        top: resolve_rem(t, root_fs),
                        right: resolve_rem(r, root_fs),
                        bottom: resolve_rem(b, root_fs),
                        left: resolve_rem(l, root_fs),
                    },
                );
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin = LogicalEdges::uniform(v);
            }
        }
        "margin-block" => {
            if let Some([s, e]) = parse_box_shorthand_2(trimmed) {
                style.margin.block_start = resolve_rem(s, root_fs);
                style.margin.block_end = resolve_rem(e, root_fs);
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.block_start = v;
                style.margin.block_end = v;
            }
        }
        "margin-inline" => {
            if let Some([s, e]) = parse_box_shorthand_2(trimmed) {
                style.margin.inline_start = resolve_rem(s, root_fs);
                style.margin.inline_end = resolve_rem(e, root_fs);
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.inline_start = v;
                style.margin.inline_end = v;
            }
        }
        "margin-block-start" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.block_start = v;
            }
        }
        "margin-block-end" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.block_end = v;
            }
        }
        "margin-inline-start" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.inline_start = v;
            }
        }
        "margin-inline-end" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.margin.inline_end = v;
            }
        }
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                set_physical_edge(wm, &mut style.margin, &name["margin-".len()..], v);
            }
        }

        // Logical & physical padding
        "padding" => {
            if let Some([t, r, b, l]) = parse_box_shorthand_4(trimmed) {
                style.padding = map_physical_edges_to_logical(
                    wm,
                    PhysicalEdges {
                        top: resolve_rem(t, root_fs),
                        right: resolve_rem(r, root_fs),
                        bottom: resolve_rem(b, root_fs),
                        left: resolve_rem(l, root_fs),
                    },
                );
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding = LogicalEdges::uniform(v);
            }
        }
        "padding-block" => {
            if let Some([s, e]) = parse_box_shorthand_2(trimmed) {
                style.padding.block_start = resolve_rem(s, root_fs);
                style.padding.block_end = resolve_rem(e, root_fs);
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.block_start = v;
                style.padding.block_end = v;
            }
        }
        "padding-inline" => {
            if let Some([s, e]) = parse_box_shorthand_2(trimmed) {
                style.padding.inline_start = resolve_rem(s, root_fs);
                style.padding.inline_end = resolve_rem(e, root_fs);
            } else if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.inline_start = v;
                style.padding.inline_end = v;
            }
        }
        "padding-block-start" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.block_start = v;
            }
        }
        "padding-block-end" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.block_end = v;
            }
        }
        "padding-inline-start" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.inline_start = v;
            }
        }
        "padding-inline-end" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                style.padding.inline_end = v;
            }
        }
        "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            if let Some(v) = parse_length_or_math(trimmed, fs, root_fs) {
                set_physical_edge(wm, &mut style.padding, &name["padding-".len()..], v);
            }
        }

        // Border widths, style, radius, and colors
        _ => return false,
    }
    true
}

fn apply_border_and_background_property(
    style: &mut ComputedStyle,
    name: &str,
    trimmed: &str,
    wm: WritingMode,
    fs: f32,
    root_fs: f32,
) -> bool {
    match name {
        "border" => {
            mark_explicit_border(style);
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                for side in ["top", "right", "bottom", "left"] {
                    set_side_border_style(style, side, bs);
                }
                if bs == BorderStyle::None {
                    style.border_width = LogicalEdges::uniform(0.0);
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width = LogicalEdges::uniform(pt);
            }
            if let Some(col) = extract_color_token(trimmed) {
                style.border_color = Some(col.clone());
                for side in ["top", "right", "bottom", "left"] {
                    set_side_border_color(style, side, &col);
                }
            }
        }
        "border-style" => {
            mark_explicit_border(style);
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                for side in ["top", "right", "bottom", "left"] {
                    set_side_border_style(style, side, bs);
                }
                if bs == BorderStyle::None {
                    style.border_width = LogicalEdges::uniform(0.0);
                }
            }
        }
        "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style" => {
            mark_explicit_border(style);
            let side = &name["border-".len()..name.len() - "-style".len()];
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, side, bs);
                if bs == BorderStyle::None {
                    set_physical_edge(wm, &mut style.border_width, side, 0.0);
                }
            }
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => {
            mark_explicit_border(style);
            let side = &name["border-".len()..name.len() - "-width".len()];
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                set_physical_edge(wm, &mut style.border_width, side, pt);
            }
        }
        "overflow-wrap" | "word-wrap" => {
            let lower = trimmed.to_ascii_lowercase();
            let norm = match lower.as_str() {
                "anywhere" => Some(OverflowWrap::Anywhere),
                "break-word" => Some(OverflowWrap::BreakWord),
                "normal" => Some(OverflowWrap::Normal),
                _ => None,
            };
            if let Some(v) = norm {
                style.inherited_ext_mut().overflow_wrap = v;
            }
        }
        "word-break" => {
            let lower = trimmed.to_ascii_lowercase();
            let norm = match lower.as_str() {
                "break-all" | "break-word" => Some(OverflowWrap::BreakWord),
                "normal" | "keep-all" => Some(OverflowWrap::Normal),
                _ => None,
            };
            if let Some(v) = norm {
                style.inherited_ext_mut().overflow_wrap = v;
            }
        }
        "border-radius" => {
            let vals: Vec<f32> = trimmed
                .split('/')
                .next()
                .unwrap_or("")
                .split_ascii_whitespace()
                .filter_map(|t| parse_length_percentage(t)?.to_pt(fs, root_fs, None))
                .map(|v| v.max(0.0))
                .collect();
            let radii = match vals.as_slice() {
                [a] => [*a, *a, *a, *a],
                [a, b] => [*a, *b, *a, *b],
                [a, b, c] => [*a, *b, *c, *b],
                [a, b, c, d, ..] => [*a, *b, *c, *d],
                [] => style.border_radii_pt,
            };
            style.border_radii_pt = radii;
            style.border_radius_pt = radii.into_iter().fold(0.0_f32, f32::max);
        }
        "border-top-left-radius" => {
            if let Some(pt) = trimmed
                .split_ascii_whitespace()
                .next()
                .and_then(parse_length_percentage)
                .and_then(|l| l.to_pt(fs, root_fs, None))
            {
                style.border_radii_pt[0] = pt.max(0.0);
                style.border_radius_pt = style.border_radii_pt.into_iter().fold(0.0_f32, f32::max);
            }
        }
        "border-top-right-radius" => {
            if let Some(pt) = trimmed
                .split_ascii_whitespace()
                .next()
                .and_then(parse_length_percentage)
                .and_then(|l| l.to_pt(fs, root_fs, None))
            {
                style.border_radii_pt[1] = pt.max(0.0);
                style.border_radius_pt = style.border_radii_pt.into_iter().fold(0.0_f32, f32::max);
            }
        }
        "border-bottom-right-radius" => {
            if let Some(pt) = trimmed
                .split_ascii_whitespace()
                .next()
                .and_then(parse_length_percentage)
                .and_then(|l| l.to_pt(fs, root_fs, None))
            {
                style.border_radii_pt[2] = pt.max(0.0);
                style.border_radius_pt = style.border_radii_pt.into_iter().fold(0.0_f32, f32::max);
            }
        }
        "border-bottom-left-radius" => {
            if let Some(pt) = trimmed
                .split_ascii_whitespace()
                .next()
                .and_then(parse_length_percentage)
                .and_then(|l| l.to_pt(fs, root_fs, None))
            {
                style.border_radii_pt[3] = pt.max(0.0);
                style.border_radius_pt = style.border_radii_pt.into_iter().fold(0.0_f32, f32::max);
            }
        }
        "border-color" => {
            mark_explicit_border(style);
            style.border_color = Some(trimmed.to_owned());
            for side in ["top", "right", "bottom", "left"] {
                set_side_border_color(style, side, trimmed);
            }
        }
        "border-inline-start-color" => {
            mark_explicit_border(style);
            let col = trimmed.to_owned();
            let phys = logical_to_physical_side(wm, "inline-start");
            set_side_border_color(style, phys, &col);
            if style.border_color.is_none() {
                style.border_color = Some(col.clone());
            }
            style.border_inline_start_color = Some(col);
        }
        "border-left-color" => {
            mark_explicit_border(style);
            let col = trimmed.to_owned();
            set_side_border_color(style, "left", &col);
            if !wm.is_vertical() {
                if style.border_color.is_none() {
                    style.border_color = Some(col.clone());
                }
                style.border_inline_start_color = Some(col);
            } else {
                style.border_color = Some(col);
            }
        }
        "border-top-color" => {
            mark_explicit_border(style);
            let col = trimmed.to_owned();
            set_side_border_color(style, "top", &col);
            if wm.is_vertical() {
                if style.border_color.is_none() {
                    style.border_color = Some(col.clone());
                }
                style.border_inline_start_color = Some(col);
            } else {
                style.border_color = Some(col);
            }
        }
        "border-right-color" => {
            mark_explicit_border(style);
            set_side_border_color(style, "right", trimmed);
            style.border_color = Some(trimmed.to_owned());
        }
        "border-bottom-color" => {
            mark_explicit_border(style);
            set_side_border_color(style, "bottom", trimmed);
            style.border_color = Some(trimmed.to_owned());
        }
        "border-block-start-color" | "border-block-end-color" | "border-inline-end-color" => {
            mark_explicit_border(style);
            let logical = &name["border-".len()..name.len() - "-color".len()];
            let phys = logical_to_physical_side(wm, logical);
            set_side_border_color(style, phys, trimmed);
            style.border_color = Some(trimmed.to_owned());
        }
        "background-color" => {
            let lower = trimmed.to_ascii_lowercase();
            style.background_color =
                (!matches!(lower.as_str(), "none" | "transparent")).then(|| trimmed.to_owned());
        }
        "background-image" => {
            let lower = trimmed.to_ascii_lowercase();
            style.background_image =
                (!matches!(lower.as_str(), "none" | "")).then(|| trimmed.to_owned());
        }
        "background-size" => {
            if !trimmed.is_empty() {
                style.local_ext_mut().background_size = Some(trimmed.to_owned());
            }
        }
        "background-position" => {
            if !trimmed.is_empty() {
                style.local_ext_mut().background_position = Some(trimmed.to_owned());
            }
        }
        "background-repeat" => {
            if !trimmed.is_empty() {
                style.local_ext_mut().background_repeat = Some(trimmed.to_owned());
            }
        }
        "background" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "none" | "transparent") {
                style.background_color = None;
                style.background_image = None;
            } else {
                if lower.contains("linear-gradient(") || lower.contains("url(") {
                    style.background_image = Some(trimmed.to_owned());
                }
                if !lower.starts_with("linear-gradient(")
                    && let Some(col) = extract_color_token(trimmed)
                {
                    style.background_color = Some(col);
                }
            }
        }
        "border-width" => {
            mark_explicit_border(style);
            if let Some([t, r, b, l]) = parse_box_shorthand_4(trimmed) {
                style.border_width = map_physical_edges_to_logical(
                    wm,
                    PhysicalEdges {
                        top: t.to_pt(fs, root_fs, None).unwrap_or(0.0).clamp(0.0, 1000.0),
                        right: r.to_pt(fs, root_fs, None).unwrap_or(0.0).clamp(0.0, 1000.0),
                        bottom: b.to_pt(fs, root_fs, None).unwrap_or(0.0).clamp(0.0, 1000.0),
                        left: l.to_pt(fs, root_fs, None).unwrap_or(0.0).clamp(0.0, 1000.0),
                    },
                );
            }
        }
        "border-block-start" => {
            mark_explicit_border(style);
            let phys = logical_to_physical_side(wm, "block-start");
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, phys, bs);
                if bs == BorderStyle::None {
                    style.border_width.block_start = 0.0;
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width.block_start = pt;
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, phys, &col);
                style.border_color = Some(col);
            }
        }
        "border-block-end" => {
            mark_explicit_border(style);
            let phys = logical_to_physical_side(wm, "block-end");
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, phys, bs);
                if bs == BorderStyle::None {
                    style.border_width.block_end = 0.0;
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width.block_end = pt;
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, phys, &col);
                style.border_color = Some(col);
            }
        }
        "border-inline-start" => {
            mark_explicit_border(style);
            let phys = logical_to_physical_side(wm, "inline-start");
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, phys, bs);
                if bs == BorderStyle::None {
                    style.border_width.inline_start = 0.0;
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width.inline_start = pt;
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, phys, &col);
                if style.border_color.is_none() {
                    style.border_color = Some(col.clone());
                }
                style.border_inline_start_color = Some(col);
            }
        }
        "border-inline-end" => {
            mark_explicit_border(style);
            let phys = logical_to_physical_side(wm, "inline-end");
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, phys, bs);
                if bs == BorderStyle::None {
                    style.border_width.inline_end = 0.0;
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                style.border_width.inline_end = pt;
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, phys, &col);
                style.border_color = Some(col);
            }
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            mark_explicit_border(style);
            let side = &name["border-".len()..];
            if let Some(bs) = extract_border_style_token(trimmed) {
                style.border_style = bs;
                set_side_border_style(style, side, bs);
                if bs == BorderStyle::None {
                    set_physical_edge(wm, &mut style.border_width, side, 0.0);
                }
            }
            if let Some(pt) = parse_border_width_pt(trimmed, fs, root_fs) {
                set_physical_edge(wm, &mut style.border_width, side, pt);
            }
            if let Some(col) = extract_color_token(trimmed) {
                set_side_border_color(style, side, &col);
                let is_inline_start =
                    (!wm.is_vertical() && side == "left") || (wm.is_vertical() && side == "top");
                if is_inline_start {
                    if style.border_color.is_none() {
                        style.border_color = Some(col.clone());
                    }
                    style.border_inline_start_color = Some(col);
                } else {
                    style.border_color = Some(col);
                }
            }
        }

        _ => return false,
    }
    true
}

fn apply_paged_and_layout_property(
    style: &mut ComputedStyle,
    name: &str,
    trimmed: &str,
    fs: f32,
    root_fs: f32,
) -> bool {
    match name {
        // Fragmentation, Paged Media, GCPM, multi-column
        "page" => {
            let p = trimmed.to_ascii_lowercase();
            style.page = (p != "auto" && !p.is_empty()).then_some(trimmed.to_owned());
        }
        "break-before" | "page-break-before" => style.break_before = parse_break_value(trimmed),
        "break-after" | "page-break-after" => style.break_after = parse_break_value(trimmed),
        "break-inside" | "page-break-inside" => {
            style.break_inside = match trimmed.to_ascii_lowercase().as_str() {
                "avoid" | "avoid-page" | "avoid-column" => BreakInside::Avoid,
                _ => BreakInside::Auto,
            };
        }
        "box-decoration-break" | "-webkit-box-decoration-break" => {
            style.box_decoration_break = match trimmed.to_ascii_lowercase().as_str() {
                "clone" => BoxDecorationBreak::Clone,
                _ => BoxDecorationBreak::Slice,
            };
        }
        "orphans" => {
            if let Ok(n) = trimmed.parse::<u16>() {
                style.orphans = n.clamp(1, 100);
            }
        }
        "widows" => {
            if let Ok(n) = trimmed.parse::<u16>() {
                style.widows = n.clamp(1, 100);
            }
        }
        "float" => {
            let lower = trimmed.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("footnote(")
                && let Some(end) = rest.find(')')
            {
                let start = "footnote(".len();
                let stream = trimmed[start..start + end].trim();
                style.float = FloatValue::Footnote;
                if !stream.is_empty() {
                    style.footnote_stream = Some(stream.to_owned());
                }
            } else if lower.starts_with("snap-block(") {
                style.float = FloatValue::SnapBlock;
            } else {
                style.float = match lower.as_str() {
                    "left" => FloatValue::Left,
                    "right" => FloatValue::Right,
                    "top" => FloatValue::Top,
                    "bottom" => FloatValue::Bottom,
                    "footnote" => FloatValue::Footnote,
                    "sidenote" | "margin-note" | "-sorane-sidenote" => FloatValue::Sidenote,
                    "block-start" => FloatValue::BlockStart,
                    "block-end" => FloatValue::BlockEnd,
                    "inline-start" => FloatValue::InlineStart,
                    "inline-end" => FloatValue::InlineEnd,
                    "snap-block" => FloatValue::SnapBlock,
                    _ => FloatValue::None,
                };
            }
        }
        "clear" => {
            style.clear = match trimmed.to_ascii_lowercase().as_str() {
                "left" | "inline-start" => ClearValue::Left,
                "right" | "inline-end" => ClearValue::Right,
                "both" => ClearValue::Both,
                _ => ClearValue::None,
            };
        }
        "position" => {
            let lower = trimmed.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("running(")
                && let Some(end) = rest.find(')')
            {
                let start = "running(".len();
                let raw_ident = trimmed[start..start + end].trim();
                if !raw_ident.is_empty() {
                    style.position = PositionValue::Running(raw_ident.to_owned());
                }
            } else {
                style.position = match lower.as_str() {
                    "relative" => PositionValue::Relative,
                    "absolute" => PositionValue::Absolute,
                    "fixed" => PositionValue::Fixed,
                    "sticky" => PositionValue::Sticky,
                    _ => PositionValue::Static,
                };
            }
        }
        "top" => style.inset_top = parse_length_or_math(trimmed, fs, root_fs),
        "right" => style.inset_right = parse_length_or_math(trimmed, fs, root_fs),
        "bottom" => style.inset_bottom = parse_length_or_math(trimmed, fs, root_fs),
        "left" => style.inset_left = parse_length_or_math(trimmed, fs, root_fs),
        "inset" => {
            if let Some([t, r, b, l]) = parse_box_shorthand_4(trimmed) {
                style.inset_top = Some(resolve_rem(t, root_fs));
                style.inset_right = Some(resolve_rem(r, root_fs));
                style.inset_bottom = Some(resolve_rem(b, root_fs));
                style.inset_left = Some(resolve_rem(l, root_fs));
            }
        }
        "string-set" => style.string_set = parse_string_set(trimmed),
        "counter-reset" => style.counter_reset = parse_counter_ops(trimmed, 0),
        "counter-set" => style.counter_set = parse_counter_ops(trimmed, 0),
        "counter-increment" => style.counter_increment = parse_counter_ops(trimmed, 1),
        "list-style" | "list-style-type" => {
            let mut found_none = false;
            let mut found_type: Option<String> = None;
            let mut found_pos: Option<String> = None;
            for tok in trimmed.split_whitespace() {
                let lower = tok.to_ascii_lowercase();
                if matches!(lower.as_str(), "inside" | "outside") {
                    if name == "list-style" {
                        found_pos = Some(lower);
                    }
                    continue;
                }
                if lower == "none" {
                    found_none = true;
                    found_type = None;
                    break;
                }
                if found_type.is_none() {
                    found_type = Some(lower);
                }
            }
            style.list_style_none = found_none;
            style.list_style_type = found_type;
            if name == "list-style" {
                style.inherited_ext_mut().list_style_position = match found_pos.as_deref() {
                    Some("inside") => ListStylePosition::Inside,
                    _ => ListStylePosition::Outside,
                };
            }
        }
        "content" => {
            style.content = parse_content_value(trimmed);
            let mut parser = cssparser::Parser::new(trimmed);
            let mut has_quote_kw = false;
            while let Ok(tok) = parser.next() {
                if let cssparser::Token::Ident(id) = tok
                    && matches!(
                        id.to_ascii_lowercase().as_str(),
                        "open-quote" | "close-quote" | "no-open-quote" | "no-close-quote"
                    )
                {
                    has_quote_kw = true;
                    break;
                }
            }
            if has_quote_kw {
                style.local_ext_mut().content_raw = Some(trimmed.to_owned());
            } else if let Some(ext) = style.local_ext.as_deref_mut() {
                ext.content_raw = None;
            }
        }
        "column-count" => {
            let lower = trimmed.to_ascii_lowercase();
            style.column_count = if lower == "auto" {
                None
            } else {
                lower
                    .parse::<u8>()
                    .ok()
                    .filter(|&n| n >= 1)
                    .map(|n| n.min(16))
            };
        }
        "columns" => {
            let mut found_count = None;
            for tok in trimmed.split_ascii_whitespace() {
                let lower = tok.to_ascii_lowercase();
                if lower == "auto" {
                    continue;
                }
                if let Ok(n) = lower.parse::<u8>()
                    && (1..=16).contains(&n)
                {
                    found_count = Some(n);
                }
            }
            style.column_count = found_count;
        }
        "column-gap" => {
            style.column_gap_pt = parse_length_or_math(trimmed, fs, root_fs)
                .and_then(|l| l.to_pt(fs, root_fs, None))
                .map(|pt| pt.clamp(0.0, 1000.0));
        }
        "column-rule" => {
            style.column_rule = (!trimmed.eq_ignore_ascii_case("none")).then(|| trimmed.to_owned());
        }
        "column-fill" => {
            style.column_fill = match trimmed.to_ascii_lowercase().as_str() {
                "balance" | "balance-all" => ColumnFill::Balance,
                _ => ColumnFill::Auto,
            };
        }
        "column-span" => {
            style.column_span = match trimmed.to_ascii_lowercase().as_str() {
                "all" => ColumnSpan::All,
                _ => ColumnSpan::None,
            };
        }
        "footnote-display" => {
            style.footnote_display = match trimmed.to_ascii_lowercase().as_str() {
                "inline" => FootnoteDisplay::Inline,
                "compact" => FootnoteDisplay::Compact,
                _ => FootnoteDisplay::Block,
            };
        }
        "footnote-policy" => {
            style.footnote_policy = match trimmed.to_ascii_lowercase().as_str() {
                "line" => FootnotePolicy::Line,
                "block" => FootnotePolicy::Block,
                _ => FootnotePolicy::Auto,
            };
        }
        "flex-direction" => {
            style.flex_direction = match trimmed.to_ascii_lowercase().as_str() {
                "row-reverse" => FlexDirectionStyle::RowReverse,
                "column" => FlexDirectionStyle::Column,
                "column-reverse" => FlexDirectionStyle::ColumnReverse,
                _ => FlexDirectionStyle::Row,
            };
        }
        "flex-wrap" => {
            style.flex_wrap = match trimmed.to_ascii_lowercase().as_str() {
                "wrap" => FlexWrapStyle::Wrap,
                "wrap-reverse" => FlexWrapStyle::WrapReverse,
                _ => FlexWrapStyle::NoWrap,
            };
        }
        "flex-grow" => {
            if let Ok(n) = trimmed.parse::<f32>()
                && n.is_finite()
                && n >= 0.0
            {
                style.flex_grow = n.min(10_000.0);
            }
        }
        "flex-shrink" => {
            if let Ok(n) = trimmed.parse::<f32>()
                && n.is_finite()
                && n >= 0.0
            {
                style.flex_shrink = n.min(10_000.0);
            }
        }
        "flex" => {
            let lower = trimmed.to_ascii_lowercase();
            match lower.as_str() {
                "none" => {
                    style.flex_grow = 0.0;
                    style.flex_shrink = 0.0;
                }
                "auto" => {
                    style.flex_grow = 1.0;
                    style.flex_shrink = 1.0;
                }
                _ => {
                    let nums: Vec<f32> = lower
                        .split_whitespace()
                        .filter_map(|t| t.parse::<f32>().ok().filter(|v| v.is_finite()))
                        .collect();
                    if let Some(&g) = nums.first()
                        && g >= 0.0
                    {
                        style.flex_grow = g.min(10_000.0);
                        style.flex_shrink =
                            nums.get(1).copied().unwrap_or(1.0).clamp(0.0, 10_000.0);
                    }
                }
            }
        }
        "gap" => {
            if let Some([row_g, col_g]) = parse_box_shorthand_2(trimmed) {
                style.row_gap_pt = row_g
                    .to_pt(fs, root_fs, None)
                    .map(|pt| pt.clamp(0.0, 1000.0));
                style.column_gap_pt = col_g
                    .to_pt(fs, root_fs, None)
                    .map(|pt| pt.clamp(0.0, 1000.0));
            } else if let Some(pt) =
                parse_length_or_math(trimmed, fs, root_fs).and_then(|l| l.to_pt(fs, root_fs, None))
            {
                let clamped = pt.clamp(0.0, 1000.0);
                style.row_gap_pt = Some(clamped);
                style.column_gap_pt = Some(clamped);
            }
        }
        "row-gap" => {
            style.row_gap_pt = parse_length_or_math(trimmed, fs, root_fs)
                .and_then(|l| l.to_pt(fs, root_fs, None))
                .map(|pt| pt.clamp(0.0, 1000.0));
        }
        "grid-template-columns" => {
            let lower = trimmed.to_ascii_lowercase();
            style.grid_template_columns = (lower != "none").then(|| trimmed.to_owned());
        }
        "grid-template-rows" => {
            if trimmed.eq_ignore_ascii_case("none") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.grid_template_rows = None;
                }
            } else {
                style.local_ext_mut().grid_template_rows = Some(trimmed.to_owned());
            }
        }
        "grid-column" => {
            if trimmed.eq_ignore_ascii_case("auto") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.grid_column = None;
                }
            } else {
                style.local_ext_mut().grid_column = Some(trimmed.to_owned());
            }
        }
        "grid-row" => {
            if trimmed.eq_ignore_ascii_case("auto") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.grid_row = None;
                }
            } else {
                style.local_ext_mut().grid_row = Some(trimmed.to_owned());
            }
        }
        "align-items" => {
            style.align_items =
                parse_align_items_keyword(trimmed).unwrap_or(AlignItemsStyle::Stretch);
        }
        "align-self" => {
            if trimmed.eq_ignore_ascii_case("auto") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.align_self = None;
                }
            } else if let Some(align) = parse_align_items_keyword(trimmed) {
                style.local_ext_mut().align_self = Some(align);
            }
        }
        "justify-items" => {
            let lower = trimmed.to_ascii_lowercase();
            if matches!(lower.as_str(), "normal" | "legacy") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.justify_items = None;
                }
            } else if let Some(align) = parse_align_items_keyword(&lower) {
                style.local_ext_mut().justify_items = Some(align);
            }
        }
        "place-items" => {
            let mut toks = trimmed.split_ascii_whitespace();
            if let Some(first) = toks.next() {
                if let Some(align) = parse_align_items_keyword(first) {
                    style.align_items = align;
                }
                let second = toks.next().unwrap_or(first);
                if let Some(justify) = parse_align_items_keyword(second) {
                    style.local_ext_mut().justify_items = Some(justify);
                }
            }
        }
        "justify-content" => {
            style.justify_content = match trimmed.to_ascii_lowercase().as_str() {
                "end" | "flex-end" => JustifyContentStyle::End,
                "center" => JustifyContentStyle::Center,
                "space-between" => JustifyContentStyle::SpaceBetween,
                "space-around" => JustifyContentStyle::SpaceAround,
                "space-evenly" => JustifyContentStyle::SpaceEvenly,
                _ => JustifyContentStyle::Start,
            };
        }
        _ => return false,
    }
    true
}

fn parse_align_items_keyword(raw: &str) -> Option<AlignItemsStyle> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "start" | "flex-start" | "self-start" | "left" => Some(AlignItemsStyle::Start),
        "end" | "flex-end" | "self-end" | "right" => Some(AlignItemsStyle::End),
        "center" => Some(AlignItemsStyle::Center),
        "stretch" => Some(AlignItemsStyle::Stretch),
        _ => None,
    }
}

fn apply_sorane_extension_property(style: &mut ComputedStyle, name: &str, trimmed: &str) -> bool {
    match name {
        "-sorane-overprint" | "overprint" => {
            if let Some(mode) = super::OverprintMode::parse_css(trimmed) {
                style.inherited_ext_mut().overprint = mode;
            }
        }
        "-sorane-processing-step" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "none" || lower == "normal" {
                style.inherited_ext_mut().processing_step = None;
            } else if let Some(step) = super::ProcessingStep::parse_css(trimmed) {
                style.inherited_ext_mut().processing_step = Some(step);
            }
        }
        "-sorane-paragraph-start-bracket" => {
            if let Some(mode) = super::ParagraphStartBracket::parse_css(trimmed) {
                style.inherited_ext_mut().paragraph_start_bracket = mode;
            }
        }
        "-sorane-gyodori" => {
            if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("auto") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.gyodori = None;
                }
            } else if let Ok(n) = trimmed.parse::<u8>()
                && n >= 1
            {
                style.local_ext_mut().gyodori = Some(n.min(16));
            }
        }
        "-sorane-jidori" => {
            if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("auto") {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.jidori = None;
                }
            } else if let Ok(n) = trimmed.parse::<u16>()
                && n >= 2
            {
                style.local_ext_mut().jidori = Some(n.min(64));
            }
        }
        "-sorane-gyodori-trim" => {
            let lower = trimmed.to_ascii_lowercase();
            match lower.as_str() {
                "auto" | "start" => style.local_ext_mut().gyodori_trim = Some(true),
                "none" => style.local_ext_mut().gyodori_trim = Some(false),
                _ => {}
            }
        }
        "-sorane-warichu-brackets" => {
            let lower = trimmed.to_ascii_lowercase();
            match lower.as_str() {
                "auto" | "always" => style.inherited_ext_mut().warichu_brackets = true,
                "none" => style.inherited_ext_mut().warichu_brackets = false,
                _ => {}
            }
        }
        "-sorane-widow-chars" => {
            if trimmed.eq_ignore_ascii_case("none") || trimmed == "0" || trimmed == "1" {
                style.inherited_ext_mut().widow_chars = 0;
            } else if let Ok(n) = trimmed.parse::<u8>()
                && n >= 2
            {
                style.inherited_ext_mut().widow_chars = n.min(6);
            }
        }
        "-sorane-mojigumi-preset" => {
            if let Some(preset) = super::MojigumiPreset::parse_css(trimmed) {
                style.inherited_ext_mut().mojigumi_preset = preset;
                match preset {
                    super::MojigumiPreset::Standard => {
                        style.text_spacing_trim = TextSpacingTrim::Normal;
                        style.space_all = false;
                        style.inherited_ext_mut().paragraph_start_bracket =
                            super::ParagraphStartBracket::Auto;
                    }
                    super::MojigumiPreset::YakumonoHankaku => {
                        style.text_spacing_trim = TextSpacingTrim::TrimAll;
                        style.space_all = false;
                        style.inherited_ext_mut().paragraph_start_bracket =
                            super::ParagraphStartBracket::Flush;
                    }
                    super::MojigumiPreset::GyomatsuHankaku => {
                        style.text_spacing_trim = TextSpacingTrim::Normal;
                        style.space_all = false;
                        style.hanging_punctuation = HangingPunctuation::AllowEnd;
                        style.inherited_ext_mut().paragraph_start_bracket =
                            super::ParagraphStartBracket::HalfWidth;
                    }
                    super::MojigumiPreset::GyomatsuZenkaku => {
                        style.text_spacing_trim = TextSpacingTrim::SpaceAll;
                        style.space_all = true;
                        style.hanging_punctuation = HangingPunctuation::None;
                        style.inherited_ext_mut().paragraph_start_bracket =
                            super::ParagraphStartBracket::FullWidth;
                    }
                }
            }
        }
        "-sorane-spread-span" => {
            let lower = trimmed.to_ascii_lowercase();
            if lower == "none" || lower == "auto" {
                if let Some(ext) = style.local_ext.as_deref_mut() {
                    ext.spread_span = false;
                }
            } else if lower == "both" || lower == "spread" {
                style.local_ext_mut().spread_span = true;
            }
        }
        _ => return false,
    }
    true
}

/// Split a CSS shorthand declaration on top-level ASCII whitespace while keeping function calls
/// (such as `rgb(200, 0, 0)` or `device-cmyk(0, 1, 1, 0)`) and quoted strings intact.
fn split_css_top_level_tokens(raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut start: Option<usize> = None;
    let mut paren_depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            if start.is_none() {
                start = Some(i);
            }
            quote = Some(b);
        } else if b == b'(' {
            if start.is_none() {
                start = Some(i);
            }
            paren_depth += 1;
        } else if b == b')' {
            paren_depth = paren_depth.saturating_sub(1);
        } else if b.is_ascii_whitespace() && paren_depth == 0 {
            if let Some(s) = start.take() {
                out.push(&raw[s..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
        i += 1;
    }
    if let Some(s) = start {
        out.push(&raw[s..]);
    }
    out
}

fn mark_explicit_border(style: &mut ComputedStyle) {
    style.local_ext_mut().explicit_border = true;
}

fn set_side_border_style(style: &mut ComputedStyle, side: &str, bs: BorderStyle) {
    style.set_side_border_style(side, bs);
}

fn set_side_border_color(style: &mut ComputedStyle, side: &str, color: &str) {
    style.set_side_border_color(side, color.to_owned());
}

fn logical_to_physical_side(wm: WritingMode, logical: &str) -> &'static str {
    match (wm, logical) {
        (WritingMode::HorizontalTb, "block-start") => "top",
        (WritingMode::HorizontalTb, "block-end") => "bottom",
        (WritingMode::HorizontalTb, "inline-start") => "left",
        (WritingMode::HorizontalTb, "inline-end") => "right",
        (WritingMode::VerticalRl, "block-start") => "right",
        (WritingMode::VerticalRl, "block-end") => "left",
        (WritingMode::VerticalRl, "inline-start") => "top",
        (WritingMode::VerticalRl, "inline-end") => "bottom",
        (WritingMode::VerticalLr, "block-start") => "left",
        (WritingMode::VerticalLr, "block-end") => "right",
        (WritingMode::VerticalLr, "inline-start") => "top",
        (WritingMode::VerticalLr, "inline-end") => "bottom",
        _ => "top",
    }
}

pub(super) fn extract_color_token(raw: &str) -> Option<String> {
    let lower_all = raw.to_ascii_lowercase();
    for prefix in [
        "rgba(",
        "rgb(",
        "device-cmyk(",
        "cmyk(",
        "spot(",
        "hsla(",
        "hsl(",
    ] {
        if let Some(start) = lower_all.find(prefix)
            && let Some(rel_end) = raw[start..].find(')')
        {
            return Some(raw[start..=start + rel_end].trim().to_owned());
        }
    }
    for tok in raw.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        if lower.starts_with('#')
            || matches!(
                lower.as_str(),
                "black"
                    | "white"
                    | "red"
                    | "gray"
                    | "grey"
                    | "blue"
                    | "green"
                    | "silver"
                    | "navy"
                    | "teal"
                    | "maroon"
                    | "olive"
                    | "purple"
                    | "orange"
                    | "yellow"
                    | "transparent"
            )
        {
            return Some(tok.to_owned());
        }
    }
    None
}

fn apply_font_variant_tokens(
    target: &mut Vec<OpenTypeFeature>,
    lower: &str,
    reset_category: Option<&[[u8; 4]]>,
) {
    if let Some(tags) = reset_category {
        target.retain(|f| !tags.contains(&f.tag));
    }
    for tok in lower.split_ascii_whitespace() {
        match tok {
            "normal" => {}
            "none" => {
                if reset_category.is_none() || reset_category.is_some_and(|t| t.contains(b"liga")) {
                    for tag in [*b"liga", *b"clig", *b"dlig", *b"hlig", *b"calt"] {
                        target.push(OpenTypeFeature::new(tag, 0));
                    }
                }
            }
            "common-ligatures" => {
                target.push(OpenTypeFeature::new(*b"liga", 1));
                target.push(OpenTypeFeature::new(*b"clig", 1));
            }
            "no-common-ligatures" => {
                target.push(OpenTypeFeature::new(*b"liga", 0));
                target.push(OpenTypeFeature::new(*b"clig", 0));
            }
            "discretionary-ligatures" => target.push(OpenTypeFeature::new(*b"dlig", 1)),
            "no-discretionary-ligatures" => target.push(OpenTypeFeature::new(*b"dlig", 0)),
            "historical-ligatures" => target.push(OpenTypeFeature::new(*b"hlig", 1)),
            "no-historical-ligatures" => target.push(OpenTypeFeature::new(*b"hlig", 0)),
            "contextual" => target.push(OpenTypeFeature::new(*b"calt", 1)),
            "no-contextual" => target.push(OpenTypeFeature::new(*b"calt", 0)),
            "lining-nums" => target.push(OpenTypeFeature::new(*b"lnum", 1)),
            "oldstyle-nums" => target.push(OpenTypeFeature::new(*b"onum", 1)),
            "proportional-nums" => target.push(OpenTypeFeature::new(*b"pnum", 1)),
            "tabular-nums" => target.push(OpenTypeFeature::new(*b"tnum", 1)),
            "diagonal-fractions" => target.push(OpenTypeFeature::new(*b"frac", 1)),
            "stacked-fractions" => target.push(OpenTypeFeature::new(*b"afrc", 1)),
            "ordinal" => target.push(OpenTypeFeature::new(*b"ordn", 1)),
            "slashed-zero" => target.push(OpenTypeFeature::new(*b"zero", 1)),
            "jis78" => target.push(OpenTypeFeature::new(*b"jp78", 1)),
            "jis83" => target.push(OpenTypeFeature::new(*b"jp83", 1)),
            "jis90" => target.push(OpenTypeFeature::new(*b"jp90", 1)),
            "jis04" => target.push(OpenTypeFeature::new(*b"jp04", 1)),
            "simplified" => target.push(OpenTypeFeature::new(*b"smpl", 1)),
            "traditional" => target.push(OpenTypeFeature::new(*b"trad", 1)),
            "full-width" => target.push(OpenTypeFeature::new(*b"fwid", 1)),
            "proportional-width" => target.push(OpenTypeFeature::new(*b"pwid", 1)),
            "ruby" => target.push(OpenTypeFeature::new(*b"ruby", 1)),
            "small-caps" => target.push(OpenTypeFeature::new(*b"smcp", 1)),
            "all-small-caps" => {
                target.push(OpenTypeFeature::new(*b"smcp", 1));
                target.push(OpenTypeFeature::new(*b"c2sc", 1));
            }
            "petite-caps" => target.push(OpenTypeFeature::new(*b"pcap", 1)),
            "all-petite-caps" => {
                target.push(OpenTypeFeature::new(*b"pcap", 1));
                target.push(OpenTypeFeature::new(*b"c2pc", 1));
            }
            "unicase" => target.push(OpenTypeFeature::new(*b"unic", 1)),
            "titling-caps" => target.push(OpenTypeFeature::new(*b"titl", 1)),
            _ => {}
        }
    }
    *target = canonicalize_features(target);
}

pub(super) fn extract_border_style_token(raw: &str) -> Option<BorderStyle> {
    for tok in raw.split_ascii_whitespace() {
        match tok.to_ascii_lowercase().as_str() {
            "solid" => return Some(BorderStyle::Solid),
            "dashed" => return Some(BorderStyle::Dashed),
            "dotted" => return Some(BorderStyle::Dotted),
            "double" => return Some(BorderStyle::Double),
            "none" | "hidden" => return Some(BorderStyle::None),
            _ => {}
        }
    }
    None
}
