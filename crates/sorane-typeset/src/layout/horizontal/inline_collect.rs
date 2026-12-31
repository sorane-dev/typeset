// SPDX-License-Identifier: MIT OR Apache-2.0

//! Horizontal inline span collection, generated pseudo-element content, and footnote preparation.

use crate::{
    box_tree::{BoxId, BoxKind, LayoutBox, ReplacedKind},
    css::{
        selector::PseudoElement,
        values::{ContentItem, ContentValue},
    },
    font::{FontVariation, OpenTypeFeature},
    inline::{
        ColorRgba, InlineRuby, InlineSpan, InlineWarichu, PaintColor, layout_inline_spans,
        parse_css_paint_color,
    },
    math::{parse_mathml_dom, parse_mathml_xml},
    style::{
        Direction, FontOpticalSizing, TextAlign, UnicodeBidi, Visibility, apply_text_transform,
    },
};

use crate::layout::{
    Paginator,
    types::{PreparedFootnote, collect_plain_text},
};

fn is_horizontal_warichu_subtree(tree: &crate::box_tree::LogicalBoxTree, box_id: BoxId) -> bool {
    let b = tree.get(box_id);
    if !matches!(b.kind, BoxKind::Inline | BoxKind::Text(_)) {
        return false;
    }
    if matches!(b.tag.as_deref(), Some("br" | "img" | "svg" | "math")) {
        return false;
    }
    b.children
        .iter()
        .all(|&cid| is_horizontal_warichu_subtree(tree, cid))
}

#[derive(Clone)]
pub(super) struct InlineStyleCtx {
    pub(super) font_weight: u16,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) mono: bool,
    pub(super) font_family: Option<String>,
    pub(super) font_features: Vec<OpenTypeFeature>,
    pub(super) font_variations: Vec<FontVariation>,
    pub(super) optical_sizing: FontOpticalSizing,
    pub(super) direction: Direction,
    pub(super) unicode_bidi: UnicodeBidi,
    pub(super) lang: Option<String>,
    pub(super) in_pre: bool,
    pub(super) href: Option<String>,
    pub(super) superscript: bool,
    pub(super) subscript: bool,
    pub(super) underline: bool,
    pub(super) line_through: bool,
    pub(super) inline_bg: Option<PaintColor>,
    pub(super) inline_border: Option<PaintColor>,
    pub(super) letter_spacing_pt: f32,
    pub(super) word_spacing_pt: f32,
    pub(super) underline_offset_pt: Option<f32>,
    pub(super) decoration_thickness_pt: Option<f32>,
    pub(super) decoration_style: crate::style::TextDecorationStyle,
    pub(super) decoration_color: Option<PaintColor>,
    pub(super) underline_position: crate::style::TextUnderlinePosition,
    pub(super) no_wrap: bool,
    pub(super) footnote_seq: Option<usize>,
    pub(super) text_shadow: Option<String>,
    pub(super) emphasis_mark: Option<char>,
    pub(super) emphasis_position: crate::style::TextEmphasisPosition,
    pub(super) emphasis_color: Option<PaintColor>,
}

impl Default for InlineStyleCtx {
    fn default() -> Self {
        Self {
            font_weight: 400,
            bold: false,
            italic: false,
            mono: false,
            font_family: None,
            font_features: Vec::new(),
            font_variations: Vec::new(),
            optical_sizing: FontOpticalSizing::Auto,
            direction: Direction::Ltr,
            unicode_bidi: UnicodeBidi::Normal,
            lang: None,
            in_pre: false,
            href: None,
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
            decoration_style: crate::style::TextDecorationStyle::Solid,
            decoration_color: None,
            underline_position: crate::style::TextUnderlinePosition::Auto,
            no_wrap: false,
            footnote_seq: None,
            text_shadow: None,
            emphasis_mark: None,
            emphasis_position: crate::style::TextEmphasisPosition::OverRight,
            emphasis_color: None,
        }
    }
}

impl InlineStyleCtx {
    pub(super) fn from_style(style: &crate::style::ComputedStyle) -> Self {
        Self {
            font_weight: style.font_weight,
            bold: style.font_weight >= 600,
            italic: matches!(style.font_style.as_str(), "italic" | "oblique"),
            mono: style
                .font_family
                .as_deref()
                .is_some_and(|f| f.to_ascii_lowercase().contains("mono")),
            font_family: style.font_family.clone(),
            font_features: style.resolved_font_features(),
            font_variations: style.font_variation_settings.clone(),
            optical_sizing: style.font_optical_sizing,
            direction: style.direction,
            unicode_bidi: style.unicode_bidi,
            lang: style.lang.clone(),
            underline: style.text_decoration_underline,
            line_through: style.text_decoration_line_through,
            letter_spacing_pt: style.letter_spacing_pt,
            word_spacing_pt: style.word_spacing_pt(),
            underline_offset_pt: style.text_underline_offset_pt,
            decoration_thickness_pt: style.text_decoration_thickness_pt,
            decoration_style: style.text_decoration_style(),
            decoration_color: style
                .text_decoration_color()
                .and_then(parse_css_paint_color),
            underline_position: style.text_underline_position(),
            text_shadow: style.text_shadow().map(str::to_owned),
            emphasis_mark: style
                .text_emphasis
                .as_deref()
                .and_then(crate::ja::parse_emphasis_mark),
            emphasis_position: style.text_emphasis_position(),
            emphasis_color: style.text_emphasis_color().and_then(parse_css_paint_color),
            ..Default::default()
        }
    }
}

impl Paginator<'_> {
    pub(in crate::layout) fn collect_inline_spans(
        &mut self,
        box_id: BoxId,
        out: &mut Vec<InlineSpan>,
        bold: bool,
        mono: bool,
        href: Option<String>,
        superscript: bool,
    ) {
        self.quote_depth = 0;
        let ctx = InlineStyleCtx {
            font_weight: if bold { 700 } else { 400 },
            bold,
            mono,
            href,
            superscript,
            ..Default::default()
        };
        self.collect_inline_spans_styled(box_id, out, &ctx);
    }

    pub(in crate::layout) fn collect_running_element_spans(
        &mut self,
        b: &LayoutBox,
        out: &mut Vec<InlineSpan>,
    ) {
        let ctx = InlineStyleCtx::from_style(&b.style);
        for &cid in &b.children {
            self.collect_inline_spans_styled(cid, out, &ctx);
        }
    }

    pub(super) fn collect_inline_spans_styled(
        &mut self,
        box_id: BoxId,
        out: &mut Vec<InlineSpan>,
        ctx: &InlineStyleCtx,
    ) {
        if self.inline_collect_depth >= 96 {
            return;
        }
        self.inline_collect_depth += 1;
        self.collect_inline_spans_styled_inner(box_id, out, ctx);
        self.inline_collect_depth -= 1;
    }

    fn collect_inline_spans_styled_inner(
        &mut self,
        box_id: BoxId,
        out: &mut Vec<InlineSpan>,
        ctx: &InlineStyleCtx,
    ) {
        let tree = self.tree;
        let b = tree.get(box_id);
        if b.html_id.is_some() {
            self.record_anchor(b);
        }
        self.record_index_marker(b);
        if matches!(b.kind, BoxKind::Footnote | BoxKind::Sidenote) {
            let stream = b.style.footnote_stream.as_deref();
            let seq = self.next_footnote_seq(stream);
            let call_text = self
                .find_footnote_pseudo_text(b, PseudoElement::FootnoteCall, seq)
                .unwrap_or_else(|| self.default_footnote_call_label(stream, seq));
            out.push(InlineSpan {
                font_features: b.style.resolved_font_features(),
                superscript: true,
                footnote_call: Some((seq, box_id)),
                ..InlineSpan::plain(
                    call_text,
                    (b.style.font_size_pt * 0.72).max(6.5),
                    false,
                    false,
                    ColorRgba::rgb(60, 60, 120),
                )
            });
            return;
        }
        if matches!(b.kind, BoxKind::LineBreak) {
            out.push(InlineSpan {
                italic: ctx.italic,
                font_family: ctx.font_family.clone(),
                href: ctx.href.clone(),
                preserve_whitespace: true,
                superscript: ctx.superscript,
                subscript: ctx.subscript,
                ..InlineSpan::plain(
                    "\n".to_owned(),
                    b.style.font_size_pt,
                    ctx.bold,
                    ctx.mono,
                    ColorRgba::BLACK,
                )
            });
            return;
        }
        if let BoxKind::Replaced(ReplacedKind::MathMl { ref xml }) = b.kind {
            if let Some(math_node) = b
                .dom_node
                .and_then(|nid| parse_mathml_dom(&self.doc.dom, nid))
                .or_else(|| parse_mathml_xml(xml))
            {
                let paint = b
                    .style
                    .color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or(PaintColor::BLACK);
                out.push(InlineSpan {
                    italic: ctx.italic,
                    font_family: b
                        .style
                        .font_family
                        .clone()
                        .or_else(|| ctx.font_family.clone()),
                    href: ctx.href.clone(),
                    superscript: ctx.superscript,
                    subscript: ctx.subscript,
                    inline_bg: ctx.inline_bg.clone(),
                    inline_border: ctx.inline_border.clone(),
                    inline_math: Some(math_node),
                    ..InlineSpan::plain_paint(
                        String::new(),
                        b.style.font_size_pt.clamp(6.5, 24.0),
                        ctx.bold,
                        false,
                        paint,
                    )
                });
            }
            return;
        }
        if let BoxKind::Generated {
            pseudo,
            ref content,
        } = b.kind
        {
            if matches!(pseudo, PseudoElement::Before | PseudoElement::After) {
                if b.style
                    .custom_properties
                    .contains_key("--sorane-content-raw")
                {
                    let mut depth = self.quote_depth;
                    let text = self.resolve_generated_quote_text(b, &mut depth);
                    self.quote_depth = depth;
                    if let Some(t) = text
                        && !t.is_empty()
                    {
                        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
                        let is_hidden = b.style.visibility() != Visibility::Visible;
                        let paint = if is_hidden {
                            PaintColor::Rgba(ColorRgba {
                                r: 0,
                                g: 0,
                                b: 0,
                                a: 0,
                            })
                        } else {
                            b.style
                                .color
                                .as_deref()
                                .and_then(parse_css_paint_color)
                                .unwrap_or(PaintColor::BLACK)
                        };
                        let t = apply_text_transform(&t, b.style.text_transform());
                        out.push(InlineSpan {
                            font_weight: if ctx.bold { 700 } else { b.style.font_weight },
                            italic: ctx.italic,
                            font_family: b
                                .style
                                .font_family
                                .clone()
                                .or_else(|| ctx.font_family.clone()),
                            lang: b.style.lang.clone().or_else(|| ctx.lang.clone()),
                            href: ctx.href.clone(),
                            superscript: ctx.superscript,
                            subscript: ctx.subscript,
                            underline: !is_hidden && ctx.underline,
                            line_through: !is_hidden && ctx.line_through,
                            ..InlineSpan::plain_paint(t, fs, ctx.bold, ctx.mono, paint)
                        });
                    }
                } else {
                    self.collect_generated_spans_with_fn(
                        b,
                        content,
                        out,
                        ctx.bold,
                        ctx.mono,
                        ctx.href.clone(),
                        ctx.superscript,
                        ctx.footnote_seq,
                    );
                }
            }
            return;
        }
        if let BoxKind::Text(ref t) = b.kind {
            let is_hidden = b.style.visibility() != Visibility::Visible;
            let default_paint = if ctx.in_pre {
                PaintColor::rgb(30, 35, 45)
            } else {
                PaintColor::BLACK
            };
            let paint = if is_hidden {
                PaintColor::Rgba(ColorRgba {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 0,
                })
            } else {
                b.style
                    .color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or(default_paint)
            };
            let preserve = ctx.in_pre || matches!(b.style.white_space.as_str(), "pre" | "pre-wrap");
            let is_pre_line = !ctx.in_pre && b.style.white_space == "pre-line";
            let no_wrap =
                !preserve && !is_pre_line && (ctx.no_wrap || b.style.white_space == "nowrap");
            let transformed = apply_text_transform(t, b.style.text_transform());
            let text = if ctx.in_pre && transformed.contains('\t') {
                transformed.replace('\t', "    ")
            } else {
                transformed
            };
            let font_size_pt = if ctx.in_pre {
                b.style.font_size_pt.clamp(6.0, 24.0)
            } else {
                b.style.font_size_pt.clamp(6.0, 48.0)
            };
            let own_features = b.style.resolved_font_features();
            let font_features = if own_features.is_empty() {
                ctx.font_features.clone()
            } else {
                own_features
            };
            let font_variations = if b.style.font_variation_settings.is_empty() {
                ctx.font_variations.clone()
            } else {
                b.style.font_variation_settings.clone()
            };
            let lang = b.style.lang.clone().or_else(|| ctx.lang.clone());
            let optical_sizing = if b.style.font_optical_sizing == FontOpticalSizing::None {
                FontOpticalSizing::None
            } else {
                ctx.optical_sizing
            };
            let resolved_weight = if b.style.font_weight != 400 {
                b.style.font_weight
            } else if ctx.font_weight != 400 {
                ctx.font_weight
            } else if ctx.bold {
                700
            } else {
                400
            };
            let direction = if b.style.direction == Direction::Rtl {
                Direction::Rtl
            } else {
                ctx.direction
            };
            let unicode_bidi = if b.style.unicode_bidi != UnicodeBidi::Normal {
                b.style.unicode_bidi
            } else {
                ctx.unicode_bidi
            };
            let font_family = b
                .style
                .font_family
                .clone()
                .or_else(|| ctx.font_family.clone());
            let inline_bg = (!is_hidden).then(|| ctx.inline_bg.clone()).flatten();
            let inline_border = (!is_hidden).then(|| ctx.inline_border.clone()).flatten();
            let underline = !is_hidden && ctx.underline;
            let line_through = !is_hidden && ctx.line_through;

            let overprint = b.style.overprint();
            let processing_step = b.style.processing_step();
            let text_shadow = (!is_hidden)
                .then(|| {
                    b.style
                        .text_shadow()
                        .map(str::to_owned)
                        .or_else(|| ctx.text_shadow.clone())
                })
                .flatten();
            let emphasis_mark = (!is_hidden)
                .then(|| {
                    b.style
                        .text_emphasis
                        .as_deref()
                        .and_then(crate::ja::parse_emphasis_mark)
                        .or(ctx.emphasis_mark)
                })
                .flatten();
            let emphasis_position = b.style.text_emphasis_position();
            let emphasis_color = (!is_hidden)
                .then(|| {
                    b.style
                        .text_emphasis_color()
                        .and_then(parse_css_paint_color)
                        .or_else(|| ctx.emphasis_color.clone())
                })
                .flatten();
            let underline_position = b.style.text_underline_position();

            if is_pre_line && text.contains('\n') {
                let mut segs = text.split('\n').peekable();
                while let Some(seg) = segs.next() {
                    if !seg.is_empty() {
                        out.push(InlineSpan {
                            font_weight: resolved_weight,
                            italic: ctx.italic,
                            font_family: font_family.clone(),
                            font_features: font_features.clone(),
                            font_variations: font_variations.clone(),
                            optical_sizing,
                            direction,
                            unicode_bidi,
                            lang: lang.clone(),
                            href: ctx.href.clone(),
                            preserve_whitespace: false,
                            no_wrap: false,
                            superscript: ctx.superscript,
                            subscript: ctx.subscript,
                            underline,
                            line_through,
                            inline_bg: inline_bg.clone(),
                            inline_border: inline_border.clone(),
                            letter_spacing_pt: ctx.letter_spacing_pt,
                            word_spacing_pt: ctx.word_spacing_pt,
                            underline_offset_pt: ctx.underline_offset_pt,
                            decoration_thickness_pt: ctx.decoration_thickness_pt,
                            decoration_style: ctx.decoration_style,
                            decoration_color: ctx.decoration_color.clone(),
                            underline_position,
                            emphasis_mark,
                            emphasis_position,
                            emphasis_color: emphasis_color.clone(),
                            overprint,
                            processing_step: processing_step.clone(),
                            text_shadow: text_shadow.clone(),
                            ..InlineSpan::plain_paint(
                                seg.to_owned(),
                                font_size_pt,
                                ctx.bold,
                                ctx.mono,
                                paint.clone(),
                            )
                        });
                    }
                    if segs.peek().is_some() {
                        out.push(InlineSpan {
                            preserve_whitespace: true,
                            ..InlineSpan::plain_paint(
                                "\n".to_owned(),
                                font_size_pt,
                                ctx.bold,
                                ctx.mono,
                                paint.clone(),
                            )
                        });
                    }
                }
                return;
            }

            out.push(InlineSpan {
                font_weight: resolved_weight,
                italic: ctx.italic,
                font_family,
                font_features,
                font_variations,
                optical_sizing,
                direction,
                unicode_bidi,
                lang,
                href: ctx.href.clone(),
                preserve_whitespace: preserve,
                no_wrap,
                superscript: ctx.superscript,
                subscript: ctx.subscript,
                underline,
                line_through,
                inline_bg,
                inline_border,
                letter_spacing_pt: ctx.letter_spacing_pt,
                word_spacing_pt: ctx.word_spacing_pt,
                underline_offset_pt: ctx.underline_offset_pt,
                decoration_thickness_pt: ctx.decoration_thickness_pt,
                decoration_style: ctx.decoration_style,
                decoration_color: ctx.decoration_color.clone(),
                underline_position,
                emphasis_mark,
                emphasis_position,
                emphasis_color,
                overprint,
                processing_step,
                text_shadow,
                ..InlineSpan::plain_paint(text, font_size_pt, ctx.bold, ctx.mono, paint)
            });
            return;
        }

        let tag = b.tag.as_deref().unwrap_or("");
        let next_in_pre = ctx.in_pre || tag == "pre";
        let (chip_bg, chip_border) = if !next_in_pre && tag == "code" {
            (
                Some(PaintColor::rgb(241, 243, 246)),
                Some(PaintColor::rgb(212, 218, 226)),
            )
        } else if tag == "kbd" {
            (
                Some(PaintColor::rgb(245, 246, 248)),
                Some(PaintColor::rgb(175, 182, 194)),
            )
        } else {
            (None, None)
        };
        let is_inline_box = matches!(
            b.kind,
            BoxKind::Inline | BoxKind::Ruby | BoxKind::RubyBase | BoxKind::RubyText
        );
        let explicit_bg = if is_inline_box {
            b.style
                .background_color
                .as_deref()
                .and_then(parse_css_paint_color)
        } else {
            None
        };
        let next_inline_bg = match explicit_bg {
            Some(c) if c.alpha() == 0 => None,
            Some(c) => Some(c),
            None => chip_bg.or_else(|| ctx.inline_bg.clone()),
        };
        let explicit_border = if is_inline_box && b.style.border_width.block_start > 0.0 {
            b.style
                .border_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .filter(|c| c.alpha() > 0)
        } else {
            None
        };

        let next_features = b.style.resolved_font_features();
        let next_bold =
            ctx.bold || b.style.font_weight >= 600 || matches!(tag, "strong" | "b" | "th");
        let next_ctx = InlineStyleCtx {
            font_weight: if b.style.font_weight != 400 {
                b.style.font_weight
            } else if next_bold {
                700
            } else {
                ctx.font_weight
            },
            bold: next_bold,
            italic: ctx.italic
                || matches!(b.style.font_style.as_str(), "italic" | "oblique")
                || matches!(tag, "em" | "i"),
            mono: ctx.mono
                || matches!(tag, "code" | "kbd" | "samp" | "pre")
                || b.style
                    .font_family
                    .as_deref()
                    .is_some_and(|f| f.to_ascii_lowercase().contains("mono")),
            font_family: b
                .style
                .font_family
                .clone()
                .or_else(|| ctx.font_family.clone()),
            font_features: if next_features.is_empty() {
                ctx.font_features.clone()
            } else {
                next_features
            },
            font_variations: if b.style.font_variation_settings.is_empty() {
                ctx.font_variations.clone()
            } else {
                b.style.font_variation_settings.clone()
            },
            optical_sizing: b.style.font_optical_sizing,
            direction: b.style.direction,
            unicode_bidi: if b.style.unicode_bidi != UnicodeBidi::Normal {
                b.style.unicode_bidi
            } else {
                ctx.unicode_bidi
            },
            lang: b.style.lang.clone().or_else(|| ctx.lang.clone()),
            in_pre: next_in_pre,
            href: if tag == "a" {
                b.dom_node
                    .and_then(|nid| self.doc.dom.attr(nid, "href"))
                    .map(str::to_owned)
                    .or_else(|| ctx.href.clone())
            } else {
                ctx.href.clone()
            },
            superscript: ctx.superscript || tag == "sup",
            subscript: ctx.subscript || tag == "sub",
            underline: ctx.underline
                || b.style.text_decoration_underline
                || matches!(tag, "u" | "ins"),
            line_through: ctx.line_through
                || b.style.text_decoration_line_through
                || matches!(tag, "del" | "s"),
            inline_bg: next_inline_bg,
            inline_border: explicit_border
                .or(chip_border)
                .or_else(|| ctx.inline_border.clone()),
            letter_spacing_pt: if b.style.letter_spacing_pt.abs() > 0.001 {
                b.style.letter_spacing_pt
            } else {
                ctx.letter_spacing_pt
            },
            word_spacing_pt: {
                let ws = b.style.word_spacing_pt();
                if ws.abs() > 0.001 {
                    ws
                } else {
                    ctx.word_spacing_pt
                }
            },
            underline_offset_pt: b.style.text_underline_offset_pt.or(ctx.underline_offset_pt),
            decoration_thickness_pt: b
                .style
                .text_decoration_thickness_pt
                .or(ctx.decoration_thickness_pt),
            decoration_style: if b
                .style
                .custom_properties
                .contains_key("--sorane-local-text-decoration-style")
            {
                b.style.text_decoration_style()
            } else {
                ctx.decoration_style
            },
            decoration_color: b
                .style
                .text_decoration_color()
                .and_then(parse_css_paint_color)
                .or_else(|| ctx.decoration_color.clone()),
            underline_position: b.style.text_underline_position(),
            no_wrap: ctx.no_wrap || b.style.white_space == "nowrap",
            footnote_seq: ctx.footnote_seq,
            text_shadow: b.style.text_shadow().map(str::to_owned),
            emphasis_mark: b
                .style
                .text_emphasis
                .as_deref()
                .and_then(crate::ja::parse_emphasis_mark)
                .or(ctx.emphasis_mark),
            emphasis_position: b.style.text_emphasis_position(),
            emphasis_color: b
                .style
                .text_emphasis_color()
                .and_then(parse_css_paint_color)
                .or_else(|| ctx.emphasis_color.clone()),
        };

        if tag == "span"
            && b.dom_node.is_some_and(|id| {
                self.doc.dom.has_class(id, "sorane-warichu")
                    || self.doc.dom.has_class(id, "warichu")
            })
            && is_horizontal_warichu_subtree(self.tree, box_id)
        {
            let text = collect_plain_text(self.tree, box_id);
            if !text.is_empty() {
                let paint = b
                    .style
                    .color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or(PaintColor::BLACK);
                let is_hidden = b.style.visibility() == Visibility::Hidden;
                let paint = if is_hidden {
                    PaintColor::Rgba(ColorRgba {
                        r: 0,
                        g: 0,
                        b: 0,
                        a: 0,
                    })
                } else {
                    paint
                };
                let add_brackets =
                    b.style.warichu_brackets() && !text.starts_with('（') && !text.starts_with('(');
                let w_fs = b.style.font_size_pt.clamp(6.0, 36.0);
                if add_brackets {
                    out.push(InlineSpan {
                        font_weight: next_ctx.font_weight,
                        italic: next_ctx.italic,
                        font_family: next_ctx.font_family.clone(),
                        lang: next_ctx.lang.clone(),
                        overprint: b.style.overprint(),
                        processing_step: b.style.processing_step(),
                        ..InlineSpan::plain_paint(
                            "（".to_owned(),
                            w_fs,
                            next_ctx.bold,
                            next_ctx.mono,
                            paint.clone(),
                        )
                    });
                }
                out.push(InlineSpan {
                    font_weight: next_ctx.font_weight,
                    italic: next_ctx.italic,
                    font_family: next_ctx.font_family.clone(),
                    font_features: next_ctx.font_features.clone(),
                    font_variations: next_ctx.font_variations.clone(),
                    optical_sizing: next_ctx.optical_sizing,
                    direction: next_ctx.direction,
                    unicode_bidi: next_ctx.unicode_bidi,
                    lang: next_ctx.lang.clone(),
                    href: next_ctx.href.clone(),
                    underline: !is_hidden && next_ctx.underline,
                    line_through: !is_hidden && next_ctx.line_through,
                    inline_bg: (!is_hidden).then(|| next_ctx.inline_bg.clone()).flatten(),
                    inline_border: (!is_hidden)
                        .then(|| next_ctx.inline_border.clone())
                        .flatten(),
                    underline_offset_pt: next_ctx.underline_offset_pt,
                    decoration_thickness_pt: next_ctx.decoration_thickness_pt,
                    decoration_style: next_ctx.decoration_style,
                    decoration_color: next_ctx.decoration_color.clone(),
                    underline_position: next_ctx.underline_position,
                    overprint: b.style.overprint(),
                    processing_step: b.style.processing_step(),
                    inline_warichu: Some(InlineWarichu { text: text.clone() }),
                    ..InlineSpan::plain_paint(
                        text,
                        w_fs,
                        next_ctx.bold,
                        next_ctx.mono,
                        paint.clone(),
                    )
                });
                if add_brackets {
                    out.push(InlineSpan {
                        font_weight: next_ctx.font_weight,
                        italic: next_ctx.italic,
                        font_family: next_ctx.font_family.clone(),
                        lang: next_ctx.lang.clone(),
                        overprint: b.style.overprint(),
                        processing_step: b.style.processing_step(),
                        ..InlineSpan::plain_paint(
                            "）".to_owned(),
                            w_fs,
                            next_ctx.bold,
                            next_ctx.mono,
                            paint,
                        )
                    });
                }
            }
            return;
        }

        if matches!(b.kind, BoxKind::Ruby) {
            let base_paint = b
                .style
                .color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or(PaintColor::BLACK);

            // Support both interleaved (`rb rt rb rt`) and grouped (`rb rb rt rt`) structures.
            let mut bases: Vec<String> = Vec::new();
            let mut rts: Vec<(String, PaintColor)> = Vec::new();
            let mut rtcs: Vec<(String, PaintColor, crate::style::RubyPosition)> = Vec::new();
            let mut pairs: Vec<(String, Option<(String, PaintColor)>)> = Vec::new();
            let mut saw_rt_after_base = false;

            let flush_pairs =
                |bases: &mut Vec<String>,
                 rts: &mut Vec<(String, PaintColor)>,
                 pairs: &mut Vec<(String, Option<(String, PaintColor)>)>| {
                    if bases.is_empty() {
                        if !rts.is_empty() {
                            let joined_rt: String = rts.iter().map(|(t, _)| t.as_str()).collect();
                            let rt_paint = rts[0].1.clone();
                            rts.clear();
                            pairs.push((String::new(), Some((joined_rt, rt_paint))));
                        }
                        return;
                    }
                    if bases.len() == rts.len() {
                        for (bt, rt) in bases.drain(..).zip(rts.drain(..)) {
                            pairs.push((bt, Some(rt)));
                        }
                    } else if rts.is_empty() {
                        for bt in bases.drain(..) {
                            pairs.push((bt, None));
                        }
                    } else {
                        let joined_base: String = bases.drain(..).collect();
                        let joined_rt: String = rts.iter().map(|(t, _)| t.as_str()).collect();
                        let rt_paint = rts[0].1.clone();
                        rts.clear();
                        pairs.push((joined_base, Some((joined_rt, rt_paint))));
                    }
                };

            for &cid in &b.children {
                let child = self.tree.get(cid);
                match child.kind {
                    BoxKind::RubyText => {
                        let txt = collect_plain_text(self.tree, cid);
                        let rt_paint = child
                            .style
                            .color
                            .as_deref()
                            .and_then(parse_css_paint_color)
                            .unwrap_or_else(|| base_paint.clone());
                        rts.push((txt, rt_paint));
                        if !bases.is_empty() {
                            saw_rt_after_base = true;
                        }
                    }
                    BoxKind::RubyTextContainer => {
                        let txt = collect_plain_text(self.tree, cid);
                        if !txt.trim().is_empty() {
                            let rtc_paint = child
                                .style
                                .color
                                .as_deref()
                                .and_then(parse_css_paint_color)
                                .unwrap_or_else(|| base_paint.clone());
                            rtcs.push((txt, rtc_paint, child.style.ruby_position));
                        }
                    }
                    _ => {
                        if saw_rt_after_base {
                            flush_pairs(&mut bases, &mut rts, &mut pairs);
                            saw_rt_after_base = false;
                        }
                        let txt = collect_plain_text(self.tree, cid);
                        if !txt.is_empty() {
                            bases.push(txt);
                        }
                    }
                }
            }
            flush_pairs(&mut bases, &mut rts, &mut pairs);

            // If `<rtc>` containers are present, pair them with the collected base/ruby group:
            // - With existing `<rt>` (or 2 `<rtc>`s), emit a dual-sided ruby (`inline_ruby` + `secondary_ruby`).
            // - With a single `<rtc>` and no `<rt>`, treat that `<rtc>` as the primary ruby annotation.
            if !rtcs.is_empty() {
                let full_base: String = pairs.iter().map(|(bt, _)| bt.as_str()).collect();
                let existing_rt: Option<(String, PaintColor)> = {
                    let mut text = String::new();
                    let mut paint: Option<PaintColor> = None;
                    for (_, rt) in &pairs {
                        if let Some((t, p)) = rt {
                            text.push_str(t);
                            if paint.is_none() {
                                paint = Some(p.clone());
                            }
                        }
                    }
                    paint.filter(|_| !text.is_empty()).map(|p| (text, p))
                };
                let (primary, secondary) = if let Some((pt, pp)) = existing_rt {
                    let (st, sp, spos) = rtcs.remove(0);
                    let sec_pos = if spos == b.style.ruby_position {
                        match b.style.ruby_position {
                            crate::style::RubyPosition::Over => crate::style::RubyPosition::Under,
                            crate::style::RubyPosition::Under => crate::style::RubyPosition::Over,
                        }
                    } else {
                        spos
                    };
                    (
                        InlineRuby {
                            base_text: full_base.clone(),
                            ruby_text: pt,
                            position: b.style.ruby_position,
                            align: b.style.ruby_align,
                            ruby_color: pp.to_rgba_fallback(),
                            ruby_paint: Some(pp),
                        },
                        Some(InlineRuby {
                            base_text: full_base.clone(),
                            ruby_text: st,
                            position: sec_pos,
                            align: b.style.ruby_align,
                            ruby_color: sp.to_rgba_fallback(),
                            ruby_paint: Some(sp),
                        }),
                    )
                } else {
                    let (pt, pp, ppos) = rtcs.remove(0);
                    let sec = if !rtcs.is_empty() {
                        let (st, sp, spos) = rtcs.remove(0);
                        let sec_pos = if spos == ppos {
                            match ppos {
                                crate::style::RubyPosition::Over => {
                                    crate::style::RubyPosition::Under
                                }
                                crate::style::RubyPosition::Under => {
                                    crate::style::RubyPosition::Over
                                }
                            }
                        } else {
                            spos
                        };
                        Some(InlineRuby {
                            base_text: full_base.clone(),
                            ruby_text: st,
                            position: sec_pos,
                            align: b.style.ruby_align,
                            ruby_color: sp.to_rgba_fallback(),
                            ruby_paint: Some(sp),
                        })
                    } else {
                        None
                    };
                    (
                        InlineRuby {
                            base_text: full_base.clone(),
                            ruby_text: pt,
                            position: ppos,
                            align: b.style.ruby_align,
                            ruby_color: pp.to_rgba_fallback(),
                            ruby_paint: Some(pp),
                        },
                        sec,
                    )
                };
                if !full_base.is_empty() {
                    out.push(InlineSpan {
                        italic: next_ctx.italic,
                        font_family: next_ctx.font_family.clone(),
                        font_features: next_ctx.font_features.clone(),
                        font_variations: next_ctx.font_variations.clone(),
                        lang: next_ctx.lang.clone(),
                        href: next_ctx.href.clone(),
                        superscript: next_ctx.superscript,
                        subscript: next_ctx.subscript,
                        underline: next_ctx.underline,
                        line_through: next_ctx.line_through,
                        inline_bg: next_ctx.inline_bg.clone(),
                        inline_border: next_ctx.inline_border.clone(),
                        letter_spacing_pt: next_ctx.letter_spacing_pt,
                        underline_offset_pt: next_ctx.underline_offset_pt,
                        decoration_thickness_pt: next_ctx.decoration_thickness_pt,
                        decoration_style: next_ctx.decoration_style,
                        decoration_color: next_ctx.decoration_color.clone(),
                        underline_position: next_ctx.underline_position,
                        emphasis_mark: next_ctx.emphasis_mark,
                        emphasis_position: next_ctx.emphasis_position,
                        emphasis_color: next_ctx.emphasis_color.clone(),
                        ruby_overhang: b.style.ruby_overhang(),
                        inline_ruby: Some(primary),
                        secondary_ruby: secondary,
                        ..InlineSpan::plain_paint(
                            full_base,
                            b.style.font_size_pt,
                            next_ctx.bold,
                            next_ctx.mono,
                            base_paint.clone(),
                        )
                    });
                }
                return;
            }

            // CSS Ruby `ruby-merge` (JLREQ §3.3.5):
            // - `separate`: keep 1-to-1 mono-ruby pairs separate
            // - `collapse`: merge all pairs into a single group-ruby
            // - `auto` (jukugo-ruby): merge into group-ruby when any pair's ruby overflows its base
            let ruby_merge = b.style.ruby_merge();
            if pairs.len() > 1
                && pairs.iter().all(|(_, rt)| rt.is_some())
                && (ruby_merge == crate::style::RubyMerge::Collapse
                    || (ruby_merge == crate::style::RubyMerge::Auto
                        && pairs.iter().any(|(bt, rt)| {
                            let b_chars = bt.chars().count().max(1);
                            let r_chars = rt.as_ref().map_or(0, |(t, _)| t.chars().count());
                            r_chars > b_chars * 2
                        })))
            {
                let joined_base: String = pairs.iter().map(|(bt, _)| bt.as_str()).collect();
                let joined_rt: String = pairs
                    .iter()
                    .filter_map(|(_, rt)| rt.as_ref().map(|(t, _)| t.as_str()))
                    .collect();
                let rt_paint = pairs
                    .iter()
                    .find_map(|(_, rt)| rt.as_ref().map(|(_, p)| p.clone()))
                    .unwrap_or_else(|| base_paint.clone());
                pairs = vec![(joined_base, Some((joined_rt, rt_paint)))];
            }

            for (base_text, rt_opt) in pairs {
                let rt_opt = rt_opt.filter(|(t, _)| !t.is_empty());
                if base_text.is_empty() && rt_opt.is_none() {
                    continue;
                }
                if let Some((ruby_text, rt_paint)) = rt_opt {
                    let ruby_color = rt_paint.to_rgba_fallback();
                    out.push(InlineSpan {
                        italic: next_ctx.italic,
                        font_family: next_ctx.font_family.clone(),
                        font_features: next_ctx.font_features.clone(),
                        font_variations: next_ctx.font_variations.clone(),
                        lang: next_ctx.lang.clone(),
                        href: next_ctx.href.clone(),
                        superscript: next_ctx.superscript,
                        subscript: next_ctx.subscript,
                        underline: next_ctx.underline,
                        line_through: next_ctx.line_through,
                        inline_bg: next_ctx.inline_bg.clone(),
                        inline_border: next_ctx.inline_border.clone(),
                        letter_spacing_pt: next_ctx.letter_spacing_pt,
                        underline_offset_pt: next_ctx.underline_offset_pt,
                        decoration_thickness_pt: next_ctx.decoration_thickness_pt,
                        decoration_style: next_ctx.decoration_style,
                        decoration_color: next_ctx.decoration_color.clone(),
                        underline_position: next_ctx.underline_position,
                        emphasis_mark: next_ctx.emphasis_mark,
                        emphasis_position: next_ctx.emphasis_position,
                        emphasis_color: next_ctx.emphasis_color.clone(),
                        ruby_overhang: b.style.ruby_overhang(),
                        inline_ruby: Some(InlineRuby {
                            base_text: base_text.clone(),
                            ruby_text,
                            position: b.style.ruby_position,
                            align: b.style.ruby_align,
                            ruby_color,
                            ruby_paint: Some(rt_paint),
                        }),
                        ..InlineSpan::plain_paint(
                            base_text,
                            b.style.font_size_pt,
                            next_ctx.bold,
                            next_ctx.mono,
                            base_paint.clone(),
                        )
                    });
                } else {
                    out.push(InlineSpan {
                        italic: next_ctx.italic,
                        font_family: next_ctx.font_family.clone(),
                        font_features: next_ctx.font_features.clone(),
                        font_variations: next_ctx.font_variations.clone(),
                        lang: next_ctx.lang.clone(),
                        href: next_ctx.href.clone(),
                        superscript: next_ctx.superscript,
                        subscript: next_ctx.subscript,
                        underline: next_ctx.underline,
                        line_through: next_ctx.line_through,
                        inline_bg: next_ctx.inline_bg.clone(),
                        inline_border: next_ctx.inline_border.clone(),
                        letter_spacing_pt: next_ctx.letter_spacing_pt,
                        underline_offset_pt: next_ctx.underline_offset_pt,
                        decoration_thickness_pt: next_ctx.decoration_thickness_pt,
                        decoration_style: next_ctx.decoration_style,
                        decoration_color: next_ctx.decoration_color.clone(),
                        underline_position: next_ctx.underline_position,
                        emphasis_mark: next_ctx.emphasis_mark,
                        emphasis_position: next_ctx.emphasis_position,
                        emphasis_color: next_ctx.emphasis_color.clone(),
                        ..InlineSpan::plain_paint(
                            base_text,
                            b.style.font_size_pt,
                            next_ctx.bold,
                            next_ctx.mono,
                            base_paint.clone(),
                        )
                    });
                }
            }
            return;
        }
        for &cid in &b.children {
            self.collect_inline_spans_styled(cid, out, &next_ctx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn collect_generated_spans_with_fn(
        &mut self,
        b: &LayoutBox,
        content: &ContentValue,
        out: &mut Vec<InlineSpan>,
        bold: bool,
        mono: bool,
        href: Option<String>,
        superscript: bool,
        footnote_seq: Option<usize>,
    ) {
        let ContentValue::Items(items) = content else {
            return;
        };
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let gen_bold = bold || b.style.font_weight >= 600;
        let gen_mono = mono
            || b.style
                .font_family
                .as_deref()
                .is_some_and(|f| f.to_ascii_lowercase().contains("mono"));
        let gen_features = b.style.resolved_font_features();
        let paint = b
            .style
            .color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or(PaintColor::BLACK);

        for item in items {
            match item {
                ContentItem::Text(t) => {
                    if !t.is_empty() {
                        out.push(InlineSpan {
                            font_family: b.style.font_family.clone(),
                            font_features: gen_features.clone(),
                            href: href.clone(),
                            superscript,
                            ..InlineSpan::plain_paint(
                                t.clone(),
                                fs,
                                gen_bold,
                                gen_mono,
                                paint.clone(),
                            )
                        });
                    }
                }
                ContentItem::Attr { name, .. } => {
                    if let Some(val) = b
                        .dom_node
                        .and_then(|nid| self.doc.dom.attr(nid, name))
                        .filter(|v| !v.is_empty())
                    {
                        out.push(InlineSpan {
                            font_family: b.style.font_family.clone(),
                            font_features: gen_features.clone(),
                            href: href.clone(),
                            superscript,
                            ..InlineSpan::plain_paint(
                                val.to_owned(),
                                fs,
                                gen_bold,
                                gen_mono,
                                paint.clone(),
                            )
                        });
                    }
                }
                ContentItem::Leader { pattern } => {
                    let leader_paint = b
                        .style
                        .color
                        .as_deref()
                        .and_then(parse_css_paint_color)
                        .unwrap_or_else(|| PaintColor::rgb(120, 120, 120));
                    out.push(InlineSpan {
                        font_family: b.style.font_family.clone(),
                        font_features: gen_features.clone(),
                        leader_pattern: Some(pattern.clone()),
                        ..InlineSpan::plain_paint(String::new(), fs, false, false, leader_paint)
                    });
                }
                ContentItem::TargetCounter {
                    target,
                    counter,
                    style,
                } => {
                    let text = self.resolve_target_counter(
                        target,
                        counter,
                        style.as_deref(),
                        b,
                        href.as_deref(),
                    );
                    if !text.is_empty() {
                        out.push(InlineSpan {
                            font_family: b.style.font_family.clone(),
                            font_features: gen_features.clone(),
                            href: href.clone(),
                            superscript,
                            ..InlineSpan::plain_paint(text, fs, gen_bold, false, paint.clone())
                        });
                    }
                }
                ContentItem::TargetCounters {
                    target,
                    counter,
                    separator,
                    style,
                } => {
                    let text = self.resolve_target_counters(
                        target,
                        counter,
                        separator,
                        style.as_deref(),
                        b,
                        href.as_deref(),
                    );
                    if !text.is_empty() {
                        out.push(InlineSpan {
                            font_family: b.style.font_family.clone(),
                            font_features: gen_features.clone(),
                            href: href.clone(),
                            superscript,
                            ..InlineSpan::plain_paint(text, fs, gen_bold, false, paint.clone())
                        });
                    }
                }
                ContentItem::Counter { name, style } => {
                    let val = match name.as_str() {
                        "page" => self.current.display_page_number as i32,
                        "pages" => {
                            self.used_forward_refs = true;
                            self.prev_total_pages.max(1) as i32
                        }
                        _ => {
                            let cur_val = self.counter_state.current_value(name);
                            if cur_val == 0
                                && let Some(seq) = footnote_seq
                                && name.to_ascii_lowercase().contains("footnote")
                            {
                                seq as i32
                            } else {
                                cur_val
                            }
                        }
                    };
                    let text = self
                        .counter_styles
                        .format_representation(val, style.as_deref());
                    if !text.is_empty() {
                        out.push(InlineSpan {
                            font_family: b.style.font_family.clone(),
                            font_features: gen_features.clone(),
                            href: href.clone(),
                            superscript,
                            ..InlineSpan::plain_paint(text, fs, gen_bold, false, paint.clone())
                        });
                    }
                }
                ContentItem::TargetText { target, content } => {
                    let text = self.resolve_target_text(target, content, b, href.as_deref());
                    if !text.is_empty() {
                        out.push(InlineSpan {
                            font_family: b.style.font_family.clone(),
                            font_features: gen_features.clone(),
                            href: href.clone(),
                            superscript,
                            ..InlineSpan::plain_paint(text, fs, gen_bold, false, paint.clone())
                        });
                    }
                }
                ContentItem::Counters {
                    name,
                    separator,
                    style,
                } => {
                    let vals = self.counter_state.all_values(name);
                    let text = vals
                        .iter()
                        .map(|&v| {
                            self.counter_styles
                                .format_representation(v, style.as_deref())
                        })
                        .collect::<Vec<_>>()
                        .join(separator);
                    if !text.is_empty() {
                        out.push(InlineSpan {
                            font_family: b.style.font_family.clone(),
                            font_features: gen_features.clone(),
                            href: href.clone(),
                            superscript,
                            ..InlineSpan::plain_paint(text, fs, gen_bold, false, paint.clone())
                        });
                    }
                }
                _ => {}
            }
        }
    }

    pub(in crate::layout) fn find_footnote_pseudo_text(
        &self,
        b: &LayoutBox,
        target_pseudo: PseudoElement,
        seq: usize,
    ) -> Option<String> {
        for &cid in &b.children {
            let child = self.tree.get(cid);
            if let BoxKind::Generated {
                pseudo,
                ref content,
            } = child.kind
                && pseudo == target_pseudo
                && let ContentValue::Items(items) = content
            {
                let mut out = String::new();
                for item in items {
                    match item {
                        ContentItem::Text(t) => out.push_str(t),
                        ContentItem::Counter { name, .. }
                            if name.eq_ignore_ascii_case("footnote") =>
                        {
                            out.push_str(&seq.to_string());
                        }
                        _ => {}
                    }
                }
                if !out.is_empty() {
                    return Some(out);
                }
            }
        }
        None
    }

    pub(in crate::layout) fn prepare_footnote(
        &mut self,
        seq: usize,
        box_id: BoxId,
        max_w: f32,
    ) -> PreparedFootnote {
        let b = self.tree.get(box_id).clone();
        let stream = b.style.footnote_stream.clone();
        let fn_font_size = b.style.font_size_pt.clamp(7.5, 9.5);
        let pseudo_has_counter = b.children.iter().any(|&cid| {
            matches!(
                &self.tree.get(cid).kind,
                BoxKind::Generated {
                    pseudo: PseudoElement::Before | PseudoElement::After,
                    content: ContentValue::Items(items),
                } if items.iter().any(|it| matches!(it, ContentItem::Counter { .. }))
            )
        });
        let marker = self
            .find_footnote_pseudo_text(&b, PseudoElement::FootnoteMarker, seq)
            .unwrap_or_else(|| {
                if pseudo_has_counter {
                    String::new()
                } else {
                    self.default_footnote_marker_label(stream.as_deref(), seq)
                }
            });
        let mut spans = if marker.is_empty() {
            Vec::new()
        } else {
            vec![InlineSpan::plain(
                marker,
                fn_font_size,
                false,
                false,
                ColorRgba::rgb(40, 40, 40),
            )]
        };
        let mut body_spans = Vec::new();
        let fn_ctx = InlineStyleCtx {
            footnote_seq: Some(seq),
            ..Default::default()
        };
        let saved_quote_depth = self.quote_depth;
        self.quote_depth = 0;
        for &cid in &b.children {
            let child = self.tree.get(cid);
            if matches!(
                child.kind,
                BoxKind::Generated {
                    pseudo: PseudoElement::FootnoteCall | PseudoElement::FootnoteMarker,
                    ..
                }
            ) {
                continue;
            }
            if child.kind.is_block_level() && !body_spans.is_empty() {
                body_spans.push(InlineSpan {
                    preserve_whitespace: true,
                    ..InlineSpan::plain(
                        "\n".to_owned(),
                        fn_font_size,
                        false,
                        false,
                        ColorRgba::BLACK,
                    )
                });
            }
            self.collect_inline_spans_styled(cid, &mut body_spans, &fn_ctx);
        }
        self.quote_depth = saved_quote_depth;
        for s in &mut body_spans {
            s.font_size_pt = s.font_size_pt.min(fn_font_size);
        }
        spans.extend(body_spans);
        let lines = layout_inline_spans(
            &spans,
            max_w.max(48.0),
            TextAlign::Left,
            Some(1.35),
            self.fonts,
        );
        let inline_width_pt = lines
            .iter()
            .map(|l| l.inline_size_pt)
            .fold(0.0_f32, f32::max);
        let height_pt = lines
            .iter()
            .map(|l| l.line_height_pt)
            .sum::<f32>()
            .max(10.0)
            + 2.0;
        PreparedFootnote {
            seq,
            box_id,
            stream,
            display: b.style.footnote_display,
            policy: b.style.footnote_policy,
            lines,
            inline_width_pt,
            height_pt,
        }
    }
}
