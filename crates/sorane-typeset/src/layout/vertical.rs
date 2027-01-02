// SPDX-License-Identifier: MIT OR Apache-2.0

//! Vertical writing (`vertical-rl`) pagination, ruby/TCY/emphasis collection, and horizontal islands.

mod comparison;

use crate::{
    box_tree::{BoxId, BoxKind, LayoutBox, ReplacedKind},
    css::{
        selector::PseudoElement,
        values::{ContentItem, ContentValue},
    },
    font::OpenTypeFeature,
    inline::{ColorRgba, PaintColor, layout_inline_spans, parse_css_paint_color},
    ja::parse_emphasis_mark,
    math::{
        MathEnv, is_block_math_dom, is_block_math_xml, layout_math, parse_mathml_dom,
        parse_mathml_xml,
    },
    style::{OverprintMode, ProcessingStep, TextAlign, TextCombineUpright, WritingMode},
    vertical::{
        VerticalInlineItem, VerticalLayoutOptions, VerticalShapedLine,
        layout_vertical_with_spacing_and_langs,
    },
};

use super::{
    Paginator,
    types::{
        DecodedImageData, DrawItem, PreparedFootnote, RectPt, SemanticTag, TaggedDrawItem,
        collect_plain_text, contains_replaced, decode_image_data_uri, detect_raster_dimensions,
        emit_math_box, make_rect_item, measure_svg_intrinsic_size, push_decorated_run,
        push_text_decoration_stroke, resolve_line_height_mult,
    },
};

fn wrap_vertical_prepress(
    item: VerticalInlineItem,
    paint: &PaintColor,
    inline_bg_paint: Option<&PaintColor>,
    overprint: OverprintMode,
    processing_step: Option<&ProcessingStep>,
) -> VerticalInlineItem {
    let custom_fg = !matches!(paint, PaintColor::Rgba(_));
    let custom_bg = inline_bg_paint.is_some_and(|p| !matches!(p, PaintColor::Rgba(_)));
    if !custom_fg && !custom_bg && overprint == OverprintMode::Auto && processing_step.is_none() {
        return item;
    }
    VerticalInlineItem::PrepressWrapped {
        paint: custom_fg.then(|| paint.clone()),
        inline_bg_paint: if custom_bg {
            inline_bg_paint.cloned()
        } else {
            None
        },
        overprint,
        processing_step: processing_step.cloned(),
        inner: Box::new(item),
    }
}

#[derive(Clone, Default)]
struct VerticalStyleCtx {
    bold: bool,
    mono: bool,
    font_family: Option<String>,
    font_features: Vec<OpenTypeFeature>,
    font_variations: Vec<crate::font::FontVariation>,
    emphasis: Option<char>,
    href: Option<String>,
    underline: bool,
    line_through: bool,
    inline_bg: Option<ColorRgba>,
    inline_bg_paint: Option<PaintColor>,
    overprint: OverprintMode,
    processing_step: Option<ProcessingStep>,
    letter_spacing_pt: f32,
    lang: Option<String>,
    decoration: crate::vertical::VerticalDecorationStyle,
}

fn wrap_vertical_decoration(
    item: VerticalInlineItem,
    decoration: &crate::vertical::VerticalDecorationStyle,
) -> VerticalInlineItem {
    if decoration.is_default() {
        item
    } else {
        VerticalInlineItem::DecorationWrapped {
            decoration: decoration.clone(),
            inner: Box::new(item),
        }
    }
}

impl VerticalStyleCtx {
    fn push_text(
        &self,
        text: &str,
        b: &LayoutBox,
        fs: f32,
        paint: &PaintColor,
        out: &mut Vec<VerticalInlineItem>,
        item_langs: &mut Vec<Option<String>>,
    ) {
        let is_hidden = b.style.visibility() != crate::style::Visibility::Visible;
        let eff_paint = if is_hidden {
            PaintColor::Rgba(ColorRgba {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            })
        } else {
            paint.clone()
        };
        let color = eff_paint.to_rgba_fallback();
        let underline = !is_hidden && self.underline;
        let line_through = !is_hidden && self.line_through;
        let inline_bg = (!is_hidden).then_some(self.inline_bg).flatten();
        let inline_bg_paint = if is_hidden {
            None
        } else {
            self.inline_bg_paint.as_ref()
        };
        let transformed = crate::style::apply_text_transform(text, b.style.text_transform());
        let text = transformed.as_str();
        let is_pre_line = b.style.white_space == "pre-line";
        if is_pre_line && text.contains('\n') {
            let mut segs = text.split('\n').peekable();
            while let Some(seg) = segs.next() {
                if !seg.is_empty() {
                    let collapsed = seg.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
                    let mut single = b.clone();
                    single.style.white_space = "normal".to_owned();
                    single.style.clear_text_transform();
                    self.push_text(&collapsed, &single, fs, &eff_paint, out, item_langs);
                }
                if segs.peek().is_some() {
                    out.push(VerticalInlineItem::LineBreak);
                    item_langs.push(self.lang.clone());
                }
            }
            return;
        }
        let own_features = b.style.resolved_font_features();
        let eff_features = if own_features.is_empty() {
            &self.font_features
        } else {
            &own_features
        };
        let eff_variations = if b.style.font_variation_settings.is_empty() {
            &self.font_variations
        } else {
            &b.style.font_variation_settings
        };
        let mut emit = |slice: &str, combined: bool| {
            if slice.is_empty() {
                return;
            }
            let raw_item = if combined {
                VerticalInlineItem::StyledTateChuYoko {
                    text: slice.into(),
                    font_size_pt: fs,
                    bold: self.bold,
                    mono: self.mono,
                    font_family: self.font_family.clone(),
                    color,
                    emphasis: self.emphasis,
                    href: self.href.clone(),
                    underline,
                    line_through,
                    inline_bg,
                }
            } else if !eff_features.is_empty() {
                VerticalInlineItem::StyledText {
                    text: slice.into(),
                    font_size_pt: fs,
                    bold: self.bold,
                    mono: self.mono,
                    font_family: self.font_family.clone(),
                    font_features: eff_features.clone(),
                    color,
                    orientation: b.style.text_orientation,
                    emphasis: self.emphasis,
                    href: self.href.clone(),
                    footnote_call: None,
                    underline,
                    line_through,
                    inline_bg,
                    letter_spacing_pt: self.letter_spacing_pt,
                }
            } else {
                VerticalInlineItem::Text {
                    text: slice.into(),
                    font_size_pt: fs,
                    bold: self.bold,
                    mono: self.mono,
                    font_family: self.font_family.clone(),
                    color,
                    orientation: b.style.text_orientation,
                    emphasis: self.emphasis,
                    href: self.href.clone(),
                    footnote_call: None,
                    underline,
                    line_through,
                    inline_bg,
                    letter_spacing_pt: self.letter_spacing_pt,
                }
            };
            let prepress_wrapped = wrap_vertical_prepress(
                raw_item,
                &eff_paint,
                inline_bg_paint,
                self.overprint,
                self.processing_step.as_ref(),
            );
            let var_wrapped = if eff_variations.is_empty() {
                prepress_wrapped
            } else {
                VerticalInlineItem::VariationWrapped {
                    font_variations: eff_variations.clone(),
                    inner: Box::new(prepress_wrapped),
                }
            };
            let final_item = wrap_vertical_decoration(var_wrapped, &self.decoration);
            out.push(final_item);
            item_langs.push(self.lang.clone());
        };
        let mode = b.style.text_combine_upright;
        let TextCombineUpright::Digits(limit) = mode else {
            emit(text, mode == TextCombineUpright::All);
            return;
        };
        // Examine whole graphemes so a keycap or variation selector stays with its base.
        // A longer number is never split into shorter upright pieces.
        let mut plain = 0;
        let mut digits = 0;
        let mut start = 0;
        for end in icu_segmenter::GraphemeClusterSegmenter::new()
            .segment_str(text)
            .skip(1)
            .chain(std::iter::once(text.len()))
        {
            if end - start != 1 || !text.as_bytes()[start].is_ascii_digit() {
                if (1..=usize::from(limit)).contains(&(start - digits)) {
                    emit(&text[plain..digits], false);
                    emit(&text[digits..start], true);
                    plain = start;
                }
                digits = end;
            }
            start = end;
        }
        emit(&text[plain..], false);
    }
}

impl Paginator<'_> {
    // has_content also includes earlier bands on this page.
    fn vertical_band_started(&self) -> bool {
        self.current.vertical_band_started()
    }

    pub(super) fn advance_vertical_column(&mut self) {
        if self.current.grid.index + 1 >= self.current.band_geometry().0 {
            self.start_new_page(self.current.page_name.clone(), false);
            return;
        }
        self.close_active_frames_for_break();
        let page = &mut self.current;
        page.grid.index += 1;
        page.cursor_x = page.vertical_start_x();
        page.island_x = None;
        page.cursor_y = page.vertical_top();
        let y = page.vertical_top() - page.grid.gap * 0.5;
        if let Some((color, width_pt)) = &page.grid.rule {
            let (x1, x2) = if page.vertical_lr {
                (
                    page.vertical_start_x(),
                    page.master.size.width_pt - page.master.margin_pt.right,
                )
            } else {
                (page.page_content_x(), page.vertical_start_x())
            };
            if (x2 - x1).abs() > 1.0 {
                page.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Line {
                        x1,
                        x2,
                        y1: y,
                        y2: y,
                        color: color.clone(),
                        width_pt: *width_pt,
                    },
                });
            }
        }
        self.reopen_active_frames_after_break();
    }

    pub(super) fn layout_vertical_box(&mut self, b: &LayoutBox, top_indent_pt: f32) {
        if self.current.grid.count > 1 && b.style.column_span == crate::style::ColumnSpan::All {
            // JLREQ §2.3 / §4.1.6 通し見出し・全段ぶち抜き:
            // If prior multi-band content already occupies the current page, advance to a fresh
            // page so the full-height spanning element never overlaps upper/lower bands; otherwise
            // place it spanning full content height at the leading edge and shift subsequent bands'
            // `x_start_override` past it.
            if self.current.grid.index > 0 || self.vertical_band_started() {
                let page_name = self.current.page_name.clone();
                self.start_new_page(page_name, false);
            }
            let saved_grid = self.current.grid.clone();
            let span_start_x = self.current.cursor_x;
            self.current.grid.count = 1;
            self.current.grid.index = 0;
            self.current.grid.max_band_w = None;
            self.current.cursor_y = self.current.vertical_top();
            self.current.island_x = None;
            self.layout_vertical_box_inner(b, top_indent_pt);
            let after_span_x = self.current.cursor_x;
            let moved = (after_span_x - span_start_x).abs() > 0.5;
            self.current.grid = saved_grid;
            self.current.grid.index = 0;
            if moved {
                self.current.grid.x_start_override = Some(after_span_x);
                self.current.cursor_x = after_span_x;
            } else {
                self.current.cursor_x = self.current.vertical_start_x();
            }
            self.current.cursor_y = self.current.vertical_top();
            self.current.island_x = None;
            return;
        }
        self.layout_vertical_box_inner(b, top_indent_pt);
    }

    fn layout_vertical_balanced_bands(
        &mut self,
        b: &LayoutBox,
        scoped: super::VerticalGrid,
        top_indent_pt: f32,
    ) {
        let base_snap = self.begin_speculative();
        let start_pages = self.completed.len();
        self.active_vertical_grid = Some(scoped.clone());
        self.current.grid = scoped.clone();
        self.current.cursor_x = self.current.vertical_start_x();
        self.current.cursor_y = self.current.vertical_top();
        self.current.island_x = None;
        for &cid in &b.children {
            self.layout_box(cid, top_indent_pt);
        }
        let fits_one_page = self.completed.len() == start_pages;
        if !fits_one_page {
            self.end_speculative();
            return;
        }
        let band_count = usize::from(self.current.band_geometry().0.max(1));
        if band_count <= 1 {
            self.end_speculative();
            return;
        }
        let page_w = self.current.page_content_w().max(16.0);
        let used_in_last_band = {
            let start = self.current.vertical_start_x();
            if self.current.vertical_lr {
                (self.current.cursor_x - start).max(0.0)
            } else {
                (start - self.current.cursor_x).max(0.0)
            }
        };
        let total_used_w = f32::from(self.current.grid.index) * page_w + used_in_last_band;
        if total_used_w <= 20.0 {
            self.end_speculative();
            return;
        }

        // Binary-search the tightest per-band block width cap `mid` that still keeps all children
        // on the same page within `band_count` bands (mirroring horizontal `layout_balanced_columns`).
        let mut lo = (total_used_w / band_count as f32).max(12.0);
        let mut hi = page_w;
        let mut best_w: Option<f32> = None;
        for _ in 0..8 {
            let mid = (lo + hi) * 0.5;
            self.restore(base_snap.clone());
            let mut trial = scoped.clone();
            trial.max_band_w = Some(mid);
            self.active_vertical_grid = Some(trial.clone());
            self.current.grid = trial;
            self.current.cursor_x = self.current.vertical_start_x();
            self.current.cursor_y = self.current.vertical_top();
            self.current.island_x = None;
            for &cid in &b.children {
                self.layout_box(cid, top_indent_pt);
            }
            if self.completed.len() == start_pages {
                best_w = Some(mid);
                hi = mid;
            } else {
                lo = mid;
            }
        }
        self.restore(base_snap);
        let mut final_grid = scoped;
        final_grid.max_band_w = best_w;
        self.active_vertical_grid = Some(final_grid.clone());
        self.current.grid = final_grid;
        self.current.cursor_x = self.current.vertical_start_x();
        self.current.cursor_y = self.current.vertical_top();
        self.current.island_x = None;
        for &cid in &b.children {
            self.layout_box(cid, top_indent_pt);
        }
        self.end_speculative();
    }

    fn layout_vertical_box_inner(&mut self, b: &LayoutBox, top_indent_pt: f32) {
        if b.style.writing_mode == WritingMode::HorizontalTb {
            self.layout_horizontal_island(b);
            return;
        }
        let tag = b.tag.as_deref().unwrap_or("");
        match &b.kind {
            BoxKind::Replaced(kind) => {
                self.layout_horizontal_island_replaced(b, kind);
            }
            BoxKind::Table => {
                if b.dom_node
                    .is_some_and(|id| self.doc.dom.has_class(id, "sorane-vertical-comparison"))
                {
                    if self.try_vertical_comparison(b, top_indent_pt) {
                        return;
                    }
                    self.finding("vertical-comparison-fallback","Vertical comparison fell back to horizontal layout. Check cell spans, embedded content and available space.",true);
                }
                self.layout_horizontal_island(b);
            }
            _ => match tag {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let level = tag[1..].parse::<u8>().unwrap_or(1);
                    self.layout_vertical_heading(b, level, top_indent_pt);
                }
                "blockquote" | "aside" | "details" => {
                    let is_quote = tag == "blockquote";
                    self.layout_vertical_chrome_container(b, is_quote, top_indent_pt);
                }
                "pre" => {
                    self.layout_horizontal_island(b);
                }
                "hr" => {
                    if !b
                        .dom_node
                        .is_some_and(|nid| self.doc.dom.has_class(nid, "sorane-pagebreak"))
                    {
                        self.current.island_x = None;
                        self.current.advance_vertical_cursor(12.0);
                    }
                }
                "p" | "dt" | "dd" | "figcaption" | "summary" | "li" => {
                    let sem = if tag == "li" {
                        SemanticTag::ListItem
                    } else {
                        SemanticTag::Paragraph
                    };
                    self.layout_vertical_paragraph(b, sem, tag == "dt", top_indent_pt);
                }
                _ => {
                    if matches!(b.kind, BoxKind::AnonymousBlock | BoxKind::Text(_)) {
                        self.layout_vertical_paragraph(
                            b,
                            SemanticTag::Paragraph,
                            false,
                            top_indent_pt,
                        );
                    } else {
                        let has_block_or_replaced = b.children.iter().any(|&cid| {
                            let child = self.tree.get(cid);
                            child.kind.is_block_level() || contains_replaced(self.tree, cid)
                        });
                        if !has_block_or_replaced && !b.children.is_empty() {
                            self.layout_vertical_paragraph(
                                b,
                                SemanticTag::Paragraph,
                                false,
                                top_indent_pt,
                            );
                        } else if let Some(cols) = b.style.column_count.filter(|&c| {
                            c > 1
                                && (c != self.current.grid.count
                                    || (b.style.column_fill == crate::style::ColumnFill::Balance
                                        && self.current.grid.max_band_w.is_none()))
                        }) {
                            let prev_active_grid = self.active_vertical_grid.clone();
                            let prev_page_grid = self.current.grid.clone();
                            let is_body_same_cols =
                                tag == "body" && cols == self.current.grid.count;
                            let scoped = super::VerticalGrid {
                                count: cols.clamp(1, 16),
                                index: 0,
                                gap: b.style.column_gap_pt.unwrap_or(prev_page_grid.gap).max(0.0),
                                rule: b
                                    .style
                                    .column_rule
                                    .as_deref()
                                    .and_then(super::types::parse_column_rule)
                                    .or_else(|| prev_page_grid.rule.clone()),
                                line_length: prev_page_grid.line_length,
                                lines: prev_page_grid.lines,
                                x_start_override: None,
                                max_band_w: None,
                            };
                            if self.current.has_content && !is_body_same_cols {
                                let page_name = self.current.page_name.clone();
                                self.start_new_page(page_name, false);
                            }
                            if b.style.column_fill == crate::style::ColumnFill::Balance {
                                self.layout_vertical_balanced_bands(b, scoped, top_indent_pt);
                            } else {
                                self.active_vertical_grid = Some(scoped.clone());
                                self.current.grid = scoped;
                                self.current.cursor_x = self.current.vertical_start_x();
                                self.current.cursor_y = self.current.vertical_top();
                                self.current.island_x = None;
                                for &cid in &b.children {
                                    self.layout_box(cid, top_indent_pt);
                                }
                            }
                            self.active_vertical_grid = prev_active_grid;
                            if !is_body_same_cols {
                                if self.current.has_content {
                                    self.pending_break = Some(crate::style::BreakValue::Page);
                                } else {
                                    self.current.grid = prev_page_grid;
                                }
                            }
                        } else {
                            for &cid in &b.children {
                                self.layout_box(cid, top_indent_pt);
                            }
                        }
                    }
                }
            },
        }
    }

    fn layout_vertical_chrome_container(
        &mut self,
        b: &LayoutBox,
        is_quote: bool,
        outer_top_indent_pt: f32,
    ) {
        self.current.island_x = None;
        let pad_right = 8.0_f32;
        let pad_left = 6.0_f32;
        let inner_top_indent = outer_top_indent_pt + 12.0;

        let start_x = self.current.cursor_x;
        let callout_defaults = if is_quote {
            None
        } else {
            super::types::default_callout_chrome_colors(&self.doc.dom, b.dom_node)
        };
        let bg_fill = b
            .style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or_else(|| {
                if let Some((_, bg)) = callout_defaults.as_ref() {
                    bg.clone()
                } else if is_quote {
                    PaintColor::rgb(250, 250, 252)
                } else {
                    PaintColor::rgb(242, 246, 253)
                }
            });
        let bar_color = b
            .style
            .border_inline_start_color
            .as_deref()
            .or(b.style.border_color.as_deref())
            .and_then(parse_css_paint_color)
            .unwrap_or_else(|| {
                if let Some((accent, _)) = callout_defaults.as_ref() {
                    accent.clone()
                } else if is_quote {
                    PaintColor::rgb(160, 170, 185)
                } else {
                    PaintColor::rgb(66, 133, 244)
                }
            });
        let bar_w = if b.style.border_width.block_start > 0.0 {
            b.style.border_width.block_start.clamp(1.0, 8.0)
        } else {
            2.5
        };

        self.push_container_frame(
            super::types::ContainerChromeSpec {
                fill: Some(bg_fill),
                background_image: b.style.background_image.clone(),
                background_size: b.style.background_size().map(str::to_owned),
                background_position: b.style.background_position().map(str::to_owned),
                background_repeat: b.style.background_repeat().map(str::to_owned),
                box_shadow: b.style.box_shadow().map(str::to_owned),
                stroke: None,
                border_style: b.style.border_style,
                accent_bar: Some((bar_color, bar_w)),
                radius_pt: b.style.border_radius_pt,
                radii_pt: b.style.border_radii_pt,
                pad_block_start: pad_right,
                clone_decorations: b.style.box_decoration_break
                    == crate::style::BoxDecorationBreak::Clone,
            },
            super::types::ActiveContainerAxis::Vertical {
                start_x,
                top_indent_pt: outer_top_indent_pt,
            },
        );

        self.current.advance_vertical_cursor(pad_right);
        for &cid in &b.children {
            self.layout_box(cid, inner_top_indent);
        }
        self.current.advance_vertical_cursor(pad_left);

        self.pop_container_frame();
        self.current.advance_vertical_cursor(8.0);
    }

    pub(super) fn layout_vertical_heading(&mut self, b: &LayoutBox, level: u8, top_indent_pt: f32) {
        self.current.island_x = None;
        let plain_title = collect_plain_text(self.tree, b.id).trim().to_owned();
        if plain_title.is_empty() {
            return;
        }
        let mut prefix = String::new();
        let mut suffix = String::new();
        for &cid in &b.children {
            let child = self.tree.get(cid);
            if let BoxKind::Generated {
                pseudo,
                ref content,
            } = child.kind
                && let ContentValue::Items(ref items) = *content
            {
                let txt = self.eval_content_items_text(child, items, None);
                match pseudo {
                    PseudoElement::Before => prefix.push_str(&txt),
                    PseudoElement::After => suffix.push_str(&txt),
                    _ => {}
                }
            }
        }
        let display_title = format!("{prefix}{plain_title}{suffix}");
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let heading_bold = b.style.font_weight >= 600;
        let heading_paint = b
            .style
            .color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or(PaintColor::Rgba(ColorRgba::BLACK));
        let base_ctx = VerticalStyleCtx {
            bold: heading_bold,
            font_family: b.style.font_family.clone(),
            font_features: b.style.resolved_font_features(),
            letter_spacing_pt: b.style.letter_spacing_pt,
            lang: b.style.lang.clone(),
            overprint: b.style.overprint(),
            processing_step: b.style.processing_step(),
            ..Default::default()
        };
        self.quote_depth = 0;
        let mut items = Vec::new();
        let mut item_langs = Vec::new();
        for &cid in &b.children {
            self.collect_vertical_items(cid, &mut items, &mut item_langs, &base_ctx);
        }
        if items.is_empty() {
            base_ctx.push_text(
                &display_title,
                b,
                fs,
                &heading_paint,
                &mut items,
                &mut item_langs,
            );
        }
        let max_h = (self.current.vertical_inline_h() - top_indent_pt).max(24.0);
        let lh_mult = resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.65);
        let jidori_target_h = b
            .style
            .jidori()
            .map(|chars| (f32::from(chars) * fs).min(max_h).max(fs));
        let mut spacing: crate::vertical::VerticalSpacing = (&b.style).into();
        spacing.jidori_target_pt = jidori_target_h;
        let layout_h = jidori_target_h.unwrap_or(max_h);
        let jidori_top_offset = if let Some(target_h) = jidori_target_h {
            match b.style.text_align {
                TextAlign::Center => ((max_h - target_h) * 0.5).max(0.0),
                TextAlign::Right => (max_h - target_h).max(0.0),
                _ => 0.0,
            }
        } else {
            0.0
        };
        let eff_top_indent = top_indent_pt + jidori_top_offset;
        let (lines, run_langs) = layout_vertical_with_spacing_and_langs(
            &items,
            &item_langs,
            layout_h,
            spacing,
            b.style.hanging_punctuation,
            lh_mult,
            VerticalLayoutOptions::default(),
            self.fonts,
        );
        if let Some(gyodori_lines) = b.style.gyodori() {
            let grid_unit = self
                .current
                .vertical_grid_unit()
                .unwrap_or_else(|| lines.first().map_or(fs * 1.75, |l| l.line_pitch_pt));
            let natural_w: f32 = lines.iter().map(|l| l.line_pitch_pt).sum();
            let band_w = (f32::from(gyodori_lines) * grid_unit).max(natural_w);
            let keep_w = (band_w + grid_unit).min(self.current.page_content_w());
            if self.current.has_content
                && self.vertical_band_started()
                && keep_w > self.current.remaining_block_w() + 0.01
            {
                self.advance_vertical_column();
            }
            self.update_anchor(b);
            self.record_toc_heading(b, level, &prefix, &plain_title);
            self.apply_string_set(b, Some(&plain_title));
            self.record_bookmark_if_needed(
                b,
                Some(level),
                &plain_title,
                &prefix,
                &suffix,
                self.current.vertical_top() + eff_top_indent,
            );
            let band_start_x = self.current.cursor_x;
            let at_band_start = !self.vertical_band_started();
            let raw_lead = (band_w - natural_w).max(0.0) * 0.5;
            let (lead, eff_band_w) = if at_band_start && b.style.gyodori_trim() && raw_lead > 0.01 {
                // JLREQ §4.1.4 / §4.1.6: suppress leading blank grid lines at page/band start
                // so the heading aligns flush to the hanmen start edge while preserving trailing
                // grid snapping for the following body line.
                let trimmed_lines = (raw_lead / grid_unit).ceil().max(1.0);
                let trimmed_w = (trimmed_lines * grid_unit).min(band_w - natural_w);
                let remaining_band = (band_w - trimmed_w).max(natural_w);
                (0.0, remaining_band)
            } else {
                (raw_lead, band_w)
            };
            self.current.advance_vertical_cursor(lead);
            let tag = SemanticTag::Heading(level);
            self.emit_vertical_lines_paginated_inner(
                &lines,
                Some(&run_langs),
                b.style.lang.as_deref(),
                &tag,
                eff_top_indent,
                false,
            );
            self.current.cursor_x = if self.current.vertical_lr {
                band_start_x + eff_band_w
            } else {
                band_start_x - eff_band_w
            };
            self.current.has_content = true;
            return;
        }
        let needed_w: f32 = lines
            .iter()
            .map(|l| self.current.grid_pitch(l.line_pitch_pt))
            .sum();
        if self.current.has_content && needed_w + 12.0 > self.current.remaining_block_w() {
            self.advance_vertical_column();
        }
        self.update_anchor(b);
        self.record_toc_heading(b, level, &prefix, &plain_title);

        self.apply_string_set(b, Some(&plain_title));
        self.record_bookmark_if_needed(
            b,
            Some(level),
            &plain_title,
            &prefix,
            &suffix,
            self.current.vertical_top() + eff_top_indent,
        );

        let tag = SemanticTag::Heading(level);
        self.emit_vertical_lines_paginated(
            &lines,
            Some(&run_langs),
            b.style.lang.as_deref(),
            &tag,
            eff_top_indent,
        );
        let default_gap = match level {
            1 => 12.0,
            2 => 8.0,
            _ => 6.0,
        };
        let after_gap = b
            .style
            .margin
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(default_gap)
            .clamp(0.0, 48.0);
        self.current.advance_vertical_cursor(after_gap);
    }

    pub(super) fn layout_vertical_paragraph(
        &mut self,
        b: &LayoutBox,
        tag: SemanticTag,
        bold: bool,
        top_indent_pt: f32,
    ) {
        let mut math_children = Vec::new();
        let mut only_math_or_ws = !b.children.is_empty();
        for &cid in &b.children {
            let child = self.tree.get(cid);
            match &child.kind {
                BoxKind::Replaced(kind @ ReplacedKind::MathMl { .. }) => {
                    math_children.push((child.clone(), kind.clone()));
                }
                BoxKind::Text(t) if t.trim().is_empty() => {}
                _ => {
                    only_math_or_ws = false;
                    break;
                }
            }
        }
        if only_math_or_ws && !math_children.is_empty() {
            for (child_box, kind) in &math_children {
                self.layout_horizontal_island_replaced(child_box, kind);
            }
            return;
        }

        self.current.island_x = None;
        let mut items = Vec::new();
        let mut item_langs = Vec::new();
        let ctx = VerticalStyleCtx {
            bold,
            font_family: b.style.font_family.clone(),
            font_features: b.style.resolved_font_features(),
            lang: b.style.lang.clone(),
            ..Default::default()
        };
        self.quote_depth = 0;
        self.collect_vertical_items(b.id, &mut items, &mut item_langs, &ctx);
        if items.is_empty() {
            return;
        }
        let fs = b.style.font_size_pt.clamp(6.0, 36.0);
        let available = (self.current.vertical_inline_h() - top_indent_pt).max(24.0);
        let margin = |value: &crate::css::values::LengthPercentage| {
            value
                .to_pt(fs, 12.0, Some(available))
                .unwrap_or(0.0)
                .max(0.0)
        };
        let start = margin(&b.style.margin.inline_start) + margin(&b.style.padding.inline_start);
        let max_h = (available
            - start
            - margin(&b.style.margin.inline_end)
            - margin(&b.style.padding.inline_end))
        .max(24.0);
        let jidori_target_h = b
            .style
            .jidori()
            .map(|chars| (f32::from(chars) * fs).min(max_h).max(fs));
        let jidori_top_offset = if let Some(target_h) = jidori_target_h {
            match b.style.text_align {
                TextAlign::Center => ((max_h - target_h) * 0.5).max(0.0),
                TextAlign::Right => (max_h - target_h).max(0.0),
                _ => 0.0,
            }
        } else {
            0.0
        };
        let eff_top_indent = top_indent_pt + start + jidori_top_offset;
        let layout_h = jidori_target_h.unwrap_or(max_h);
        let mut spacing: crate::vertical::VerticalSpacing = (&b.style).into();
        spacing.jidori_target_pt = jidori_target_h;
        let lh_mult = resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.75);
        let first_indent = b
            .style
            .text_indent
            .and_then(|l| l.to_pt(fs, 12.0, Some(layout_h)))
            .unwrap_or(0.0)
            .max(-start);
        let (lines, run_langs) = layout_vertical_with_spacing_and_langs(
            &items,
            &item_langs,
            layout_h,
            spacing,
            b.style.hanging_punctuation,
            lh_mult,
            VerticalLayoutOptions {
                first_line_indent_pt: first_indent,
                justify: matches!(b.style.text_align, TextAlign::Justify),
            },
            self.fonts,
        );
        let mut rest = lines.as_slice();
        let orphans = usize::from(b.style.orphans.max(1));
        let widows = usize::from(b.style.widows.max(1));
        while !rest.is_empty() {
            if self.completed.len() >= super::MAX_PAGES {
                break;
            }
            let mut space = self.current.remaining_block_w() + 0.001;
            let fit = rest
                .iter()
                .take_while(|line| {
                    space -= self.current.grid_pitch(line.line_pitch_pt);
                    space >= 0.
                })
                .count();
            let mut take = fit;
            if fit < rest.len() {
                let balanced = fit.min(rest.len().saturating_sub(widows));
                if balanced >= orphans {
                    take = balanced;
                } else if self.vertical_band_started() {
                    self.advance_vertical_column();
                    continue;
                } else {
                    // An empty band cannot satisfy both minima. Always make progress.
                    take = fit.max(1);
                }
            }
            if rest.len() == lines.len() {
                self.update_anchor(b);
            }
            if self
                .current
                .grid
                .line_length
                .is_some_and(|length| length > self.current.band_geometry().1 + 0.01)
            {
                self.finding(
                    "grid-too-tall",
                    "Requested character count exceeds the available band height.",
                    false,
                );
            }
            if rest[..take].iter().any(|l| l.inline_size_pt > max_h + 0.1)
                && b.style.hanging_punctuation == crate::style::HangingPunctuation::None
            {
                self.finding(
                    "vertical-line-overflow",
                    "An unbreakable run exceeds the vertical line length.",
                    false,
                );
            }
            let line_offset = lines.len() - rest.len();
            self.emit_vertical_lines_paginated(
                &rest[..take],
                Some(&run_langs[line_offset..line_offset + take]),
                b.style.lang.as_deref(),
                &tag,
                eff_top_indent,
            );
            rest = &rest[take..];
            if !rest.is_empty() {
                self.advance_vertical_column();
            }
        }
        if self.current.grid.lines.is_none() {
            self.current.advance_vertical_cursor(6.0);
        }
    }

    fn collect_vertical_items(
        &mut self,
        box_id: BoxId,
        out: &mut Vec<VerticalInlineItem>,
        item_langs: &mut Vec<Option<String>>,
        ctx: &VerticalStyleCtx,
    ) {
        self.collect_vertical_items_depth(box_id, out, item_langs, ctx, 0);
    }

    fn collect_vertical_items_depth(
        &mut self,
        box_id: BoxId,
        out: &mut Vec<VerticalInlineItem>,
        item_langs: &mut Vec<Option<String>>,
        ctx: &VerticalStyleCtx,
        depth: usize,
    ) {
        if depth >= super::MAX_LAYOUT_DEPTH {
            return;
        }
        let tree = self.tree;
        let b = tree.get(box_id);
        let tag = b.tag.as_deref().unwrap_or("");
        let cur_emph = b
            .style
            .text_emphasis
            .as_deref()
            .map_or(ctx.emphasis, parse_emphasis_mark);
        let next_bold =
            ctx.bold || b.style.font_weight >= 600 || matches!(tag, "strong" | "b" | "th");
        let next_mono = ctx.mono
            || matches!(tag, "code" | "kbd" | "samp" | "pre")
            || b.style
                .font_family
                .as_deref()
                .is_some_and(|f| f.to_ascii_lowercase().contains("mono"));
        let next_href = if tag == "a" {
            b.dom_node
                .and_then(|nid| self.doc.dom.attr(nid, "href"))
                .map(str::to_owned)
                .or_else(|| ctx.href.clone())
        } else {
            ctx.href.clone()
        };
        let paint = b
            .style
            .color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or(PaintColor::Rgba(ColorRgba::BLACK));
        let color = paint.to_rgba_fallback();
        let explicit_bg_paint = if !matches!(b.kind, BoxKind::Block | BoxKind::AnonymousBlock) {
            b.style
                .background_color
                .as_deref()
                .and_then(parse_css_paint_color)
        } else {
            None
        };
        let chip_bg = if tag == "mark" {
            Some(PaintColor::Rgba(ColorRgba::rgb(255, 243, 163)))
        } else if tag == "code" || tag == "kbd" {
            Some(PaintColor::Rgba(ColorRgba::rgb(241, 243, 246)))
        } else if tag == "ins" {
            Some(PaintColor::Rgba(ColorRgba::rgb(230, 246, 230)))
        } else {
            None
        };
        let next_inline_bg_paint = match explicit_bg_paint {
            Some(c) if c.alpha() == 0 => None,
            Some(c) => Some(c),
            None => chip_bg.or_else(|| ctx.inline_bg_paint.clone()),
        };
        let next_inline_bg = next_inline_bg_paint
            .as_ref()
            .map(PaintColor::to_rgba_fallback);
        let next_overprint = b.style.overprint();
        let next_processing_step = b.style.processing_step();
        let next_features = b.style.resolved_font_features();
        let next_ctx = VerticalStyleCtx {
            bold: next_bold,
            mono: next_mono,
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
            emphasis: cur_emph,
            href: next_href.clone(),
            underline: ctx.underline
                || b.style.text_decoration_underline
                || matches!(tag, "u" | "ins"),
            line_through: ctx.line_through
                || b.style.text_decoration_line_through
                || matches!(tag, "del" | "s"),
            inline_bg: next_inline_bg,
            inline_bg_paint: next_inline_bg_paint.clone(),
            overprint: next_overprint,
            processing_step: next_processing_step.clone(),
            letter_spacing_pt: if b.style.letter_spacing_pt.abs() > 0.001 {
                b.style.letter_spacing_pt
            } else {
                ctx.letter_spacing_pt
            },
            lang: b.style.lang.clone().or_else(|| ctx.lang.clone()),
            decoration: crate::vertical::VerticalDecorationStyle {
                decoration_style: b
                    .style
                    .explicit_text_decoration_style()
                    .unwrap_or(ctx.decoration.decoration_style),
                decoration_color: b
                    .style
                    .text_decoration_color()
                    .and_then(parse_css_paint_color)
                    .or_else(|| ctx.decoration.decoration_color.clone()),
                underline_position: b.style.text_underline_position(),
                underline_offset_pt: b
                    .style
                    .text_underline_offset_pt
                    .or(ctx.decoration.underline_offset_pt),
                decoration_thickness_pt: b
                    .style
                    .text_decoration_thickness_pt
                    .or(ctx.decoration.decoration_thickness_pt),
                emphasis_position: b.style.text_emphasis_position(),
                emphasis_color: b
                    .style
                    .text_emphasis_color()
                    .and_then(parse_css_paint_color)
                    .or_else(|| ctx.decoration.emphasis_color.clone()),
                ruby_emphasis_mark: None,
                ruby_overhang: b.style.ruby_overhang(),
                warichu_brackets: b.style.warichu_brackets(),
            },
        };

        if matches!(b.kind, BoxKind::Footnote | BoxKind::Sidenote) {
            let stream = b.style.footnote_stream.as_deref();
            let seq = self.next_footnote_seq(stream);
            let call_text = self
                .find_footnote_pseudo_text(b, PseudoElement::FootnoteCall, seq)
                .unwrap_or_else(|| self.default_footnote_call_label(stream, seq));
            out.push(VerticalInlineItem::Text {
                text: call_text,
                font_size_pt: (b.style.font_size_pt * 0.65).max(6.5),
                bold: false,
                mono: false,
                font_family: None,
                color: ColorRgba::rgb(60, 60, 120),
                orientation: b.style.text_orientation,
                emphasis: None,
                href: None,
                footnote_call: Some((seq, box_id)),
                underline: false,
                line_through: false,
                inline_bg: None,
                letter_spacing_pt: 0.0,
            });
            item_langs.push(next_ctx.lang.clone());
            return;
        }
        if matches!(b.kind, BoxKind::LineBreak) {
            out.push(VerticalInlineItem::LineBreak);
            item_langs.push(next_ctx.lang.clone());
            return;
        }
        if let BoxKind::Generated {
            pseudo,
            ref content,
        } = b.kind
        {
            if matches!(pseudo, PseudoElement::Before | PseudoElement::After) {
                let gen_fs = b.style.font_size_pt.clamp(6.0, 36.0);
                if b.style.content_raw().is_some() {
                    let mut depth = self.quote_depth;
                    let res = self.resolve_generated_quote_text(b, &mut depth);
                    self.quote_depth = depth;
                    if let Some(t) = res
                        && !t.is_empty()
                    {
                        next_ctx.push_text(&t, b, gen_fs, &paint, out, item_langs);
                    }
                } else if let ContentValue::Items(ref items) = *content {
                    let mut buf_items: Vec<ContentItem> = Vec::new();
                    for item in items {
                        if let ContentItem::Leader { pattern } = item {
                            if !buf_items.is_empty() {
                                let text = self.eval_content_items_text_with_href(
                                    b,
                                    &buf_items,
                                    None,
                                    next_ctx.href.as_deref(),
                                );
                                next_ctx.push_text(&text, b, gen_fs, &paint, out, item_langs);
                                buf_items.clear();
                            }
                            let leader_paint = b
                                .style
                                .color
                                .as_deref()
                                .and_then(parse_css_paint_color)
                                .unwrap_or_else(|| PaintColor::Rgba(ColorRgba::rgb(120, 120, 120)));
                            out.push(wrap_vertical_prepress(
                                VerticalInlineItem::Leader {
                                    pattern: pattern.clone(),
                                    font_size_pt: gen_fs,
                                    color: leader_paint.to_rgba_fallback(),
                                    font_family: b.style.font_family.clone(),
                                },
                                &leader_paint,
                                None,
                                next_overprint,
                                next_processing_step.as_ref(),
                            ));
                            item_langs.push(next_ctx.lang.clone());
                        } else {
                            buf_items.push(item.clone());
                        }
                    }
                    if !buf_items.is_empty() {
                        let text = self.eval_content_items_text_with_href(
                            b,
                            &buf_items,
                            None,
                            next_ctx.href.as_deref(),
                        );
                        next_ctx.push_text(&text, b, gen_fs, &paint, out, item_langs);
                    }
                }
            }
            return;
        }
        if tag == "span"
            && let Some(dom_id) = b.dom_node
        {
            let kanbun_kind = if self.doc.dom.has_class(dom_id, "sorane-kaeriten")
                || self.doc.dom.has_class(dom_id, "kaeriten")
            {
                Some(crate::vertical::KanbunMarkKind::Kaeriten)
            } else if self.doc.dom.has_class(dom_id, "sorane-okurigana")
                || self.doc.dom.has_class(dom_id, "okurigana")
            {
                Some(crate::vertical::KanbunMarkKind::Okurigana)
            } else if self.doc.dom.has_class(dom_id, "sorane-tateten")
                || self.doc.dom.has_class(dom_id, "tateten")
            {
                Some(crate::vertical::KanbunMarkKind::Tateten)
            } else {
                None
            };
            if let Some(kind) = kanbun_kind {
                let raw_text = collect_plain_text(self.tree, box_id);
                if !raw_text.trim().is_empty() {
                    let fs = b.style.font_size_pt.clamp(6.0, 36.0);
                    let item = wrap_vertical_prepress(
                        VerticalInlineItem::KanbunAnnotation {
                            kind,
                            text: raw_text,
                            font_size_pt: fs,
                            bold: next_bold,
                            color,
                        },
                        &paint,
                        None,
                        next_overprint,
                        next_processing_step.as_ref(),
                    );
                    out.push(wrap_vertical_decoration(item, &next_ctx.decoration));
                    item_langs.push(next_ctx.lang.clone());
                }
                return;
            }
        }
        if tag == "span"
            && b.dom_node.is_some_and(|id| {
                self.doc.dom.has_class(id, "sorane-warichu")
                    || self.doc.dom.has_class(id, "warichu")
            })
            && is_warichu_inline_subtree(self.tree, box_id)
        {
            let (has_bold, inline_href) =
                collect_warichu_inline_meta(&self.doc.dom, self.tree, box_id);
            let raw_text = collect_plain_text(self.tree, box_id);
            let fs = b.style.font_size_pt.clamp(6., 36.);
            let emit_brackets = b.style.warichu_brackets()
                && !raw_text.starts_with('（')
                && !raw_text.starts_with('(');
            if emit_brackets {
                next_ctx.push_text("（", b, fs, &paint, out, item_langs);
            }
            let item = wrap_vertical_prepress(
                VerticalInlineItem::Warichu {
                    text: raw_text,
                    font_size_pt: fs,
                    bold: next_bold || has_bold,
                    color,
                    href: inline_href.or(next_href),
                },
                &paint,
                None,
                next_overprint,
                next_processing_step.as_ref(),
            );
            out.push(wrap_vertical_decoration(item, &next_ctx.decoration));
            item_langs.push(next_ctx.lang.clone());
            if emit_brackets {
                next_ctx.push_text("）", b, fs, &paint, out, item_langs);
            }
            return;
        }
        if b.style.text_combine_upright == TextCombineUpright::All {
            let text = collect_plain_text(self.tree, box_id);
            next_ctx.push_text(
                text.trim(),
                b,
                b.style.font_size_pt.clamp(6.0, 36.0),
                &paint,
                out,
                item_langs,
            );
            return;
        }
        if matches!(b.kind, BoxKind::Ruby) {
            let mut ruby_dec = next_ctx.decoration.clone();
            ruby_dec.ruby_emphasis_mark = next_ctx.emphasis;
            let mut bases = Vec::new();
            let mut readings = Vec::new();
            let mut rtcs: Vec<(String, crate::style::RubyPosition)> = Vec::new();
            for &cid in &b.children {
                let child = self.tree.get(cid);
                if child.tag.as_deref() == Some("rp") {
                    continue;
                }
                let text = collect_plain_text(self.tree, cid);
                if text.trim().is_empty() {
                    continue;
                }
                match child.kind {
                    BoxKind::RubyText => readings.push(text),
                    BoxKind::RubyTextContainer => rtcs.push((text, child.style.ruby_position)),
                    _ => bases.push(text),
                }
            }
            if !rtcs.is_empty() {
                let full_base = bases.concat();
                let fs = b.style.font_size_pt.clamp(6.0, 36.0);
                if !full_base.is_empty() {
                    if !readings.is_empty() {
                        let (sec_text, raw_sec_pos) = rtcs.remove(0);
                        let sec_pos = if raw_sec_pos == b.style.ruby_position {
                            match b.style.ruby_position {
                                crate::style::RubyPosition::Over => {
                                    crate::style::RubyPosition::Under
                                }
                                crate::style::RubyPosition::Under => {
                                    crate::style::RubyPosition::Over
                                }
                            }
                        } else {
                            raw_sec_pos
                        };
                        let item = wrap_vertical_prepress(
                            VerticalInlineItem::DoubleRuby {
                                base: full_base,
                                ruby_text: readings.concat(),
                                secondary_ruby_text: sec_text,
                                font_size_pt: fs,
                                bold: next_bold,
                                color,
                                ruby_position: b.style.ruby_position,
                                secondary_ruby_position: sec_pos,
                                ruby_align: b.style.ruby_align,
                                href: next_href.clone(),
                            },
                            &paint,
                            None,
                            next_overprint,
                            next_processing_step.as_ref(),
                        );
                        out.push(wrap_vertical_decoration(item, &ruby_dec));
                        item_langs.push(next_ctx.lang.clone());
                    } else {
                        let (pri_text, pri_pos) = rtcs.remove(0);
                        if !rtcs.is_empty() {
                            let (sec_text, raw_sec_pos) = rtcs.remove(0);
                            let sec_pos = if raw_sec_pos == pri_pos {
                                match pri_pos {
                                    crate::style::RubyPosition::Over => {
                                        crate::style::RubyPosition::Under
                                    }
                                    crate::style::RubyPosition::Under => {
                                        crate::style::RubyPosition::Over
                                    }
                                }
                            } else {
                                raw_sec_pos
                            };
                            let item = wrap_vertical_prepress(
                                VerticalInlineItem::DoubleRuby {
                                    base: full_base,
                                    ruby_text: pri_text,
                                    secondary_ruby_text: sec_text,
                                    font_size_pt: fs,
                                    bold: next_bold,
                                    color,
                                    ruby_position: pri_pos,
                                    secondary_ruby_position: sec_pos,
                                    ruby_align: b.style.ruby_align,
                                    href: next_href.clone(),
                                },
                                &paint,
                                None,
                                next_overprint,
                                next_processing_step.as_ref(),
                            );
                            out.push(wrap_vertical_decoration(item, &ruby_dec));
                            item_langs.push(next_ctx.lang.clone());
                        } else {
                            let item = wrap_vertical_prepress(
                                VerticalInlineItem::Ruby {
                                    base: full_base,
                                    ruby_text: pri_text,
                                    font_size_pt: fs,
                                    bold: next_bold,
                                    color,
                                    ruby_position: pri_pos,
                                    ruby_align: b.style.ruby_align,
                                    href: next_href.clone(),
                                },
                                &paint,
                                None,
                                next_overprint,
                                next_processing_step.as_ref(),
                            );
                            out.push(wrap_vertical_decoration(item, &ruby_dec));
                            item_langs.push(next_ctx.lang.clone());
                        }
                    }
                }
                return;
            }
            // CSS Ruby `ruby-merge` (JLREQ §3.3.5):
            // - `separate`: preserve mono-ruby pairs unless counts mismatch.
            // - `collapse`: always merge into a single group ruby.
            // - `auto`: promote to jukugo-ruby when any pair's reading exceeds 2x base char count.
            let should_merge = bases.len() != readings.len()
                || match b.style.ruby_merge() {
                    crate::style::RubyMerge::Collapse => bases.len() > 1,
                    crate::style::RubyMerge::Auto => {
                        bases.len() > 1
                            && bases
                                .iter()
                                .zip(readings.iter())
                                .any(|(rb, rt)| rt.chars().count() > rb.chars().count() * 2)
                    }
                    crate::style::RubyMerge::Separate => false,
                };
            if should_merge {
                bases = vec![bases.concat()];
                readings = vec![readings.concat()];
            }
            for (base, ruby_text) in bases.into_iter().zip(readings) {
                let item = wrap_vertical_prepress(
                    VerticalInlineItem::Ruby {
                        base,
                        ruby_text,
                        font_size_pt: b.style.font_size_pt.clamp(6.0, 36.0),
                        bold: next_bold,
                        color,
                        ruby_position: b.style.ruby_position,
                        ruby_align: b.style.ruby_align,
                        href: next_href.clone(),
                    },
                    &paint,
                    None,
                    next_overprint,
                    next_processing_step.as_ref(),
                );
                out.push(wrap_vertical_decoration(item, &ruby_dec));
                item_langs.push(next_ctx.lang.clone());
            }
            return;
        }
        if let BoxKind::Text(ref t) = b.kind {
            next_ctx.push_text(
                t,
                b,
                b.style.font_size_pt.clamp(6.0, 36.0),
                &paint,
                out,
                item_langs,
            );
            return;
        }
        for &cid in &b.children {
            self.collect_vertical_items_depth(cid, out, item_langs, &next_ctx, depth + 1);
        }
    }

    /// Place a vertical-mode `float: sidenote` in the top margin (頭注) with X-axis collision
    /// avoidance, or return `Some(PreparedFootnote)` to fall back to the bottom footnote area.
    fn place_vertical_sidenote(
        &mut self,
        seq: usize,
        box_id: BoxId,
        col_center_x: f32,
    ) -> Option<PreparedFootnote> {
        const TOP_EDGE_INSET: f32 = 8.0;
        const GUTTER: f32 = 6.0;
        const MIN_TOP_NOTE_H: f32 = 24.0;
        const NOTE_GAP_X: f32 = 8.0;

        let content_w = self.current.page_content_w();
        let avail_top_h = (self.current.master.margin_pt.top - TOP_EDGE_INSET - GUTTER).max(0.0);
        if avail_top_h < MIN_TOP_NOTE_H {
            return Some(self.prepare_footnote(seq, box_id, content_w));
        }

        let content_left = self.current.page_content_x();
        let content_right = content_left + content_w;
        let note_w = (content_w * 0.28).clamp(56.0, 140.0);
        let note = self.prepare_footnote(seq, box_id, note_w);
        if note.height_pt > avail_top_h + 1.0 {
            return Some(self.prepare_footnote(seq, box_id, content_w));
        }

        let actual_w = note.inline_width_pt.clamp(24.0, note_w);
        let note_x = if !self.current.vertical_lr {
            let right_limit = (col_center_x + actual_w * 0.5)
                .min(self.current.sidenote_top_next_right_x)
                .min(content_right);
            let x = right_limit - actual_w;
            if x < content_left - 1.0 {
                return Some(self.prepare_footnote(seq, box_id, content_w));
            }
            self.current.sidenote_top_next_right_x = x - NOTE_GAP_X;
            x
        } else {
            let x = (col_center_x - actual_w * 0.5)
                .max(self.current.sidenote_top_next_left_x)
                .max(content_left);
            if x + actual_w > content_right + 1.0 {
                return Some(self.prepare_footnote(seq, box_id, content_w));
            }
            self.current.sidenote_top_next_left_x = x + actual_w + NOTE_GAP_X;
            x
        };

        let start_y =
            (self.current.master.margin_pt.top - GUTTER - note.height_pt).max(TOP_EDGE_INSET);
        let rule_w = (actual_w * 0.45).min(28.0);
        let rule_y = start_y + note.height_pt + 1.5;
        self.current.items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: DrawItem::Line {
                x1: note_x,
                y1: rule_y,
                x2: note_x + rule_w,
                y2: rule_y,
                color: PaintColor::rgb(175, 175, 185),
                width_pt: 0.5,
            },
        });
        let mut cur_y = start_y;
        for sline in &note.lines {
            let baseline_y = cur_y + sline.ascent_pt;
            for run in &sline.runs {
                push_decorated_run(
                    &mut self.current.items,
                    run,
                    note_x,
                    baseline_y,
                    &SemanticTag::Footnote,
                );
            }
            cur_y += sline.line_height_pt;
        }
        self.current.has_content = true;
        None
    }

    pub(super) fn emit_vertical_lines_paginated(
        &mut self,
        lines: &[VerticalShapedLine],
        run_langs: Option<&[Vec<Option<String>>]>,
        block_lang: Option<&str>,
        tag: &SemanticTag,
        top_indent_pt: f32,
    ) {
        self.emit_vertical_lines_paginated_inner(
            lines,
            run_langs,
            block_lang,
            tag,
            top_indent_pt,
            true,
        );
    }

    fn emit_vertical_lines_paginated_inner(
        &mut self,
        lines: &[VerticalShapedLine],
        run_langs: Option<&[Vec<Option<String>>]>,
        block_lang: Option<&str>,
        tag: &SemanticTag,
        top_indent_pt: f32,
        snap_pitch_to_grid: bool,
    ) {
        for (line_idx, line) in lines.iter().enumerate() {
            let line_langs = run_langs.and_then(|all| all.get(line_idx));
            let pitch = if !snap_pitch_to_grid
                || matches!(
                    tag,
                    SemanticTag::TableHeaderCell
                        | SemanticTag::TableDataCell
                        | SemanticTag::StructuredTableCell(_)
                ) {
                line.line_pitch_pt
            } else {
                self.current.grid_pitch(line.line_pitch_pt)
            };
            if pitch > self.current.remaining_block_w() + 0.001
                && self.current.has_content
                && self.vertical_band_started()
            {
                self.advance_vertical_column();
            }
            let col_center_x = self.current.vertical_col_center_x(pitch);
            if !line.footnote_calls.is_empty() {
                let fn_w = self.current.page_content_w();
                let mut sidenote_calls = Vec::new();
                let mut regular_calls = Vec::new();
                for &(seq, fid) in &line.footnote_calls {
                    if matches!(self.tree.get(fid).kind, BoxKind::Sidenote) {
                        sidenote_calls.push((seq, fid));
                    } else {
                        regular_calls.push((seq, fid));
                    }
                }
                let mut notes: Vec<PreparedFootnote> = Vec::new();
                for (seq, sid) in sidenote_calls {
                    if let Some(fallback) = self.place_vertical_sidenote(seq, sid, col_center_x) {
                        notes.push(fallback);
                    }
                }
                for (seq, fid) in regular_calls {
                    notes.push(self.prepare_footnote(seq, fid, fn_w));
                }
                for note in notes {
                    let next_h = self.current.compute_footnote_area_height_with(&[&note]);
                    if next_h <= self.current.content_h() * 0.45 {
                        self.current.push_footnote(note);
                    } else {
                        self.deferred_footnotes.push(note);
                    }
                }
            }
            let top_y = self.current.vertical_top() + top_indent_pt;
            for (run_idx, run) in line.runs.iter().enumerate() {
                let run_lang = line_langs
                    .and_then(|ls| ls.get(run_idx))
                    .and_then(|l| l.clone())
                    .or_else(|| block_lang.map(str::to_owned));
                let rx = col_center_x + run.cross_offset_pt;
                let ry = top_y + run.inline_offset_pt;
                let fs = run.combined_em_pt.unwrap_or(run.font_size_pt);
                let advance = run.combined_em_pt.unwrap_or(run.advance_pt);
                let top = if run.combined_em_pt.is_some() {
                    ry - crate::vertical::combined_baseline(fs, run.font_size_pt)
                } else {
                    ry
                };
                let paint = run.effective_paint();
                if paint.alpha() == 0 {
                    continue;
                }
                let has_prepress =
                    run.overprint != OverprintMode::Auto || run.processing_step.is_some();
                if has_prepress {
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::PrepressPush {
                            overprint: run.overprint,
                            processing_step: run.processing_step.clone(),
                        },
                    });
                }
                if let Some(bg_paint) = run.effective_inline_bg()
                    && run.advance_pt > 0.0
                {
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::Rect {
                            rect: RectPt {
                                x: col_center_x - fs * 0.54,
                                y: top - 0.8,
                                w: fs * 1.08,
                                h: advance + 1.6,
                            },
                            fill: Some(bg_paint),
                            stroke: None,
                        },
                    });
                }
                self.current.items.push(TaggedDrawItem {
                    tag: tag.clone(),
                    item: DrawItem::TextRun {
                        x: rx,
                        baseline_y: ry,
                        font_id: run.font_id,
                        font_size_pt: run.font_size_pt,
                        color: paint.clone(),
                        text: run.text.clone(),
                        glyphs: run.glyphs.clone(),
                        advance_pt: run.advance_pt,
                        rotation_deg: run.rotation_deg,
                        href: run.href.clone(),
                        font_variations: run.font_variations.clone(),
                        lang: run_lang,
                    },
                });
                if run.advance_pt > 0.0 {
                    let stroke_w = run
                        .decoration_thickness_pt
                        .unwrap_or_else(|| (fs * 0.065).clamp(0.45, 1.2));
                    let dec_color = run.decoration_color.as_ref().unwrap_or(&paint);
                    if run.underline {
                        // JLREQ §3.3.10: vertical side line (傍線) on right (default) or left (`text-underline-position: left`).
                        let base_off = fs * 0.56 + run.underline_offset_pt.unwrap_or(0.0);
                        let lx = if run.underline_position.vertical_is_left() {
                            col_center_x - base_off
                        } else {
                            col_center_x + base_off
                        };
                        push_text_decoration_stroke(
                            &mut self.current.items,
                            lx,
                            top,
                            lx,
                            top + advance,
                            dec_color,
                            stroke_w,
                            run.decoration_style,
                        );
                    }
                    if run.line_through {
                        push_text_decoration_stroke(
                            &mut self.current.items,
                            col_center_x,
                            top,
                            col_center_x,
                            top + advance,
                            dec_color,
                            stroke_w,
                            run.decoration_style,
                        );
                    }
                }
                if has_prepress {
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::PrepressPop,
                    });
                }
            }
            self.current.advance_vertical_cursor(pitch);
            self.current.has_content = true;
        }
    }

    pub(super) fn ensure_horizontal_island_band(&mut self) -> (f32, f32) {
        if let Some(bx) = self.current.island_x {
            return (bx, self.current.island_w);
        }
        let cw = self.current.content_w().max(1.0);
        let band_w = (cw * 0.62).clamp(160.0_f32.min(cw), cw);
        let slot_w = if let Some(unit) = self.current.vertical_grid_unit() {
            let raw = band_w + 8.0;
            let snapped = ((raw / unit - 0.0001).ceil().max(1.0)) * unit;
            if snapped <= cw + 0.01 {
                snapped
            } else {
                ((cw / unit).floor().max(1.0)) * unit
            }
        } else {
            band_w + 8.0
        };
        let eff_band_w = band_w.min(slot_w);
        if slot_w > self.current.remaining_block_w() + 0.01
            && self.current.has_content
            && self.vertical_band_started()
        {
            self.advance_vertical_column();
        }
        let pad = (slot_w - eff_band_w).max(0.0) * 0.5;
        let band_x = if self.current.vertical_lr {
            let max_slot_start =
                (self.current.master.size.width_pt - self.current.master.margin_pt.right - slot_w)
                    .max(self.current.content_x());
            let slot_start = self.current.cursor_x.min(max_slot_start);
            self.current.cursor_x = slot_start + slot_w;
            slot_start + pad
        } else {
            let slot_left = (self.current.cursor_x - slot_w).max(self.current.content_x());
            self.current.cursor_x = slot_left;
            slot_left + pad
        };
        self.current.island_x = Some(band_x);
        self.current.island_w = eff_band_w;
        self.current.island_y = self.current.vertical_top();
        (band_x, eff_band_w)
    }

    pub(super) fn layout_horizontal_island(&mut self, b: &LayoutBox) {
        let (band_x, band_w) = self.ensure_horizontal_island_band();
        let mut cur_y = self.current.island_y;
        let max_y = self.current.vertical_top() + self.current.vertical_inline_h();

        let tag = b.tag.as_deref().unwrap_or("");
        if matches!(b.kind, BoxKind::Table) {
            let params = super::table::TableStyleParams::from_style(&b.style);
            let mut parts = self.collect_table_parts(b, band_w);
            let (raw_hdr, hdr_cols) = self.place_table_section_grid(&parts.header_rows, true);
            let (raw_body, body_cols) = self.place_table_section_grid(&parts.body_rows, false);
            let (raw_ftr, ftr_cols) = self.place_table_section_grid(&parts.footer_rows, false);
            let total_cols = hdr_cols.max(body_cols).max(ftr_cols).max(1);
            let cols_avail_w =
                (band_w - params.h_gap * (total_cols + 1) as f32).max(24.0 * total_cols as f32);
            self.merge_cell_width_hints(
                &mut parts.col_width_hints,
                &[&raw_hdr, &raw_body, &raw_ftr],
                total_cols,
                cols_avail_w,
            );
            let pad = 4.0_f32;
            let table_explicit_fs = b.style.has_explicit_font_size();
            let col_widths = self.compute_table_column_widths(
                total_cols,
                cols_avail_w,
                pad,
                &[&raw_hdr, &raw_body, &raw_ftr],
                &parts.col_width_hints,
                table_explicit_fs,
                params.layout,
            );
            let hdr_sec = self.measure_table_section(
                &parts.header_rows,
                raw_hdr,
                &col_widths,
                pad,
                table_explicit_fs,
            );
            let body_sec = self.measure_table_section(
                &parts.body_rows,
                raw_body,
                &col_widths,
                pad,
                table_explicit_fs,
            );
            let ftr_sec = self.measure_table_section(
                &parts.footer_rows,
                raw_ftr,
                &col_widths,
                pad,
                table_explicit_fs,
            );
            let caption_w = (col_widths.iter().sum::<f32>()
                + params.h_gap * (total_cols + 1) as f32)
                .max(band_w.min(48.0));
            let top_cap_lines: Vec<Vec<crate::inline::ShapedLine>> = parts
                .top_captions
                .iter()
                .map(|&cid| self.layout_table_caption_lines(cid, caption_w))
                .collect();
            let bottom_cap_lines: Vec<Vec<crate::inline::ShapedLine>> = parts
                .bottom_captions
                .iter()
                .map(|&cid| self.layout_table_caption_lines(cid, caption_w))
                .collect();
            let cap_h = |sets: &[Vec<crate::inline::ShapedLine>]| -> f32 {
                sets.iter()
                    .filter(|ls| !ls.is_empty())
                    .map(|ls| ls.iter().map(|l| l.line_height_pt).sum::<f32>() + 3.0)
                    .sum()
            };
            let has_hdr = !hdr_sec.cells.is_empty();
            let has_body = !body_sec.cells.is_empty();
            let has_ftr = !ftr_sec.cells.is_empty();
            let header_band = super::table::TableBand {
                table: b.id,
                first_row: 0,
                repeated: false,
                is_footer: false,
                draw_top_rule: true,
                draw_bottom_rule: !has_body && !has_ftr,
            };
            let body_band = super::table::TableBand {
                first_row: hdr_sec.row_ids.len(),
                draw_top_rule: !has_hdr,
                draw_bottom_rule: !has_ftr,
                ..header_band
            };
            let footer_band = super::table::TableBand {
                first_row: hdr_sec.row_ids.len() + body_sec.row_ids.len(),
                is_footer: true,
                draw_top_rule: !has_hdr && !has_body,
                draw_bottom_rule: true,
                ..header_band
            };
            let v_gap = params.v_gap;
            let row_count = hdr_sec.row_ids.len() + body_sec.row_ids.len() + ftr_sec.row_ids.len();
            let est_h: f32 = cap_h(&top_cap_lines)
                + v_gap * (row_count as f32 + 1.0)
                + hdr_sec.row_heights.iter().sum::<f32>()
                + body_sec.row_heights.iter().sum::<f32>()
                + ftr_sec.row_heights.iter().sum::<f32>()
                + cap_h(&bottom_cap_lines);
            let target_x = if cur_y + est_h > max_y && cur_y > self.current.vertical_top() + 1.0 {
                self.current.island_x = None;
                let (nbx, _nbw) = self.ensure_horizontal_island_band();
                cur_y = self.current.island_y;
                nbx
            } else {
                band_x
            };
            let saved_y = self.current.cursor_y;
            self.current.cursor_y = cur_y;
            for lines in &top_cap_lines {
                self.emit_table_caption_lines(lines, target_x, true, b.id.0);
            }
            if v_gap > 0.0 {
                self.current.cursor_y += v_gap;
            }
            if !hdr_sec.cells.is_empty() {
                self.emit_table_band(
                    &hdr_sec,
                    0..hdr_sec.row_ids.len(),
                    header_band,
                    target_x,
                    &col_widths,
                    pad,
                    &params,
                );
            }
            if !body_sec.cells.is_empty() {
                self.emit_table_band(
                    &body_sec,
                    0..body_sec.row_ids.len(),
                    body_band,
                    target_x,
                    &col_widths,
                    pad,
                    &params,
                );
            }
            if !ftr_sec.cells.is_empty() {
                self.emit_table_band(
                    &ftr_sec,
                    0..ftr_sec.row_ids.len(),
                    footer_band,
                    target_x,
                    &col_widths,
                    pad,
                    &params,
                );
            }
            for lines in &bottom_cap_lines {
                self.emit_table_caption_lines(lines, target_x, false, b.id.0);
            }
            self.current.island_y = self.current.cursor_y + 10.0;
            self.current.cursor_y = saved_y;
            return;
        }

        if tag == "pre" {
            let spans = self.collect_pre_spans(b);
            if spans.is_empty() || spans.iter().all(|s| s.text.is_empty()) {
                return;
            }
            let pad = 6.0_f32;
            let code_fs = spans.first().map_or(8.5, |s| s.font_size_pt);
            let lh_mult = resolve_line_height_mult(b.style.line_height.as_deref(), code_fs, 1.35);
            let lines = layout_inline_spans(
                &spans,
                (band_w - pad * 2.0).max(32.0),
                TextAlign::Left,
                Some(lh_mult),
                self.fonts,
            );
            let box_h = lines.iter().map(|l| l.line_height_pt).sum::<f32>() + pad * 2.0;
            let fill = b
                .style
                .background_color
                .as_deref()
                .and_then(crate::inline::parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(245, 247, 250));
            let stroke_color = b
                .style
                .border_color
                .as_deref()
                .and_then(crate::inline::parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(210, 216, 224));
            let stroke_w = if b.style.border_width.block_start > 0.0 {
                b.style.border_width.block_start.clamp(0.4, 4.0)
            } else {
                0.5
            };
            let radius = if b.style.border_radius_pt > 0.0 {
                b.style.border_radius_pt
            } else {
                2.5
            };
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: make_rect_item(
                    RectPt {
                        x: band_x,
                        y: cur_y,
                        w: band_w,
                        h: box_h,
                    },
                    radius,
                    Some(fill),
                    Some((stroke_color, stroke_w)),
                ),
            });
            cur_y += pad;
            for line in &lines {
                self.emit_line_at(line, band_x + pad, cur_y, &SemanticTag::Code);
                cur_y += line.line_height_pt;
            }
            self.current.island_y = cur_y + pad + 10.0;
            return;
        }

        if let BoxKind::Replaced(ref kind) = b.kind {
            self.layout_horizontal_island_replaced(b, kind);
            return;
        }

        self.render_subtree_in_column(b.id, band_x, band_w, None, &mut cur_y);
        self.current.island_y = cur_y + 10.0;
    }

    pub(super) fn layout_horizontal_island_replaced(&mut self, b: &LayoutBox, kind: &ReplacedKind) {
        let (band_x, band_w) = self.ensure_horizontal_island_band();
        let cur_y = self.current.island_y;
        match kind {
            ReplacedKind::Svg { xml } => {
                if xml.len() > crate::svg_compat::MAX_SVG_BYTES {
                    return;
                }
                let bytes = xml.as_bytes();
                let (iw, ih) = measure_svg_intrinsic_size(bytes, &self.usvg_fontdb, (180.0, 60.0));
                let scale = (band_w / iw).min(1.0);
                let w = (iw * scale).max(1.0);
                let h = (ih * scale).max(1.0);
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Figure { alt: String::new() },
                    item: DrawItem::Svg {
                        rect: RectPt {
                            x: band_x + (band_w - w) * 0.5,
                            y: cur_y,
                            w,
                            h,
                        },
                        svg_bytes: bytes.to_vec(),
                    },
                });
                self.current.island_y = cur_y + h + 10.0;
                self.current.has_content = true;
            }
            ReplacedKind::Image { src, alt } => match decode_image_data_uri(src) {
                Some(DecodedImageData::Svg(bytes)) => {
                    let (iw, ih) =
                        measure_svg_intrinsic_size(&bytes, &self.usvg_fontdb, (180.0, 60.0));
                    let scale = (band_w / iw).min(1.0);
                    let w = (iw * scale).max(1.0);
                    let h = (ih * scale).max(1.0);
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Figure { alt: alt.clone() },
                        item: DrawItem::Svg {
                            rect: RectPt {
                                x: band_x + (band_w - w) * 0.5,
                                y: cur_y,
                                w,
                                h,
                            },
                            svg_bytes: bytes,
                        },
                    });
                    self.current.island_y = cur_y + h + 10.0;
                    self.current.has_content = true;
                }
                Some(DecodedImageData::Raster(data, format)) => {
                    if let Some((px_w, px_h)) = detect_raster_dimensions(&data, format) {
                        let iw = (px_w as f32 * 0.75).max(1.0);
                        let ih = (px_h as f32 * 0.75).max(1.0);
                        let scale = (band_w / iw).min(1.0);
                        let w = (iw * scale).max(1.0);
                        let h = (ih * scale).max(1.0);
                        self.current.items.push(TaggedDrawItem {
                            tag: SemanticTag::Figure { alt: alt.clone() },
                            item: DrawItem::RasterImage {
                                rect: RectPt {
                                    x: band_x + (band_w - w) * 0.5,
                                    y: cur_y,
                                    w,
                                    h,
                                },
                                data,
                                format,
                            },
                        });
                        self.current.island_y = cur_y + h + 10.0;
                        self.current.has_content = true;
                    }
                }
                None => {}
            },
            ReplacedKind::MathMl { xml } => {
                if let Some(math_node) = b
                    .dom_node
                    .and_then(|nid| parse_mathml_dom(&self.doc.dom, nid))
                    .or_else(|| parse_mathml_xml(xml))
                {
                    let display_style = b
                        .dom_node
                        .map(|nid| is_block_math_dom(&self.doc.dom, nid))
                        .unwrap_or_else(|| is_block_math_xml(xml))
                        || !xml.to_ascii_lowercase().contains("display=\"inline\"");
                    let env = MathEnv {
                        base_font_size_pt: b.style.font_size_pt.clamp(8.5, 22.0),
                        display_style,
                        script_level: 0,
                        cramped: false,
                        color: PaintColor::BLACK,
                        font_family: b.style.font_family.clone(),
                        variant: None,
                        background: None,
                    };
                    let mut math = layout_math(&math_node, &env, self.fonts);
                    if math.width_pt > band_w && band_w > 16.0 {
                        math.scale(band_w / math.width_pt);
                    }
                    let draw_x = band_x + ((band_w - math.width_pt) * 0.5).max(0.0);
                    let baseline_y = cur_y + math.ascent_pt + 2.0;
                    emit_math_box(
                        &mut self.current.items,
                        &math,
                        draw_x,
                        baseline_y,
                        &SemanticTag::Paragraph,
                        None,
                    );
                    self.current.island_y = cur_y + math.ascent_pt + math.descent_pt + 10.0;
                    self.current.has_content = true;
                }
            }
        }
    }
}

fn is_warichu_inline_subtree(tree: &crate::box_tree::LogicalBoxTree, box_id: BoxId) -> bool {
    is_warichu_inline_subtree_depth(tree, box_id, 0)
}

fn is_warichu_inline_subtree_depth(
    tree: &crate::box_tree::LogicalBoxTree,
    box_id: BoxId,
    depth: usize,
) -> bool {
    if depth >= super::MAX_LAYOUT_DEPTH {
        return false;
    }
    let b = tree.get(box_id);
    if matches!(
        b.kind,
        BoxKind::Ruby | BoxKind::Footnote | BoxKind::Table | BoxKind::Replaced(_)
    ) {
        return false;
    }
    if matches!(b.kind, BoxKind::Text(_)) {
        return true;
    }
    let tag = b.tag.as_deref().unwrap_or("");
    if !matches!(
        tag,
        "span"
            | "u"
            | "ins"
            | "b"
            | "strong"
            | "i"
            | "em"
            | "a"
            | "del"
            | "s"
            | "mark"
            | "small"
            | "sub"
            | "sup"
    ) {
        return false;
    }
    b.children
        .iter()
        .all(|&cid| is_warichu_inline_subtree_depth(tree, cid, depth + 1))
}

fn collect_warichu_inline_meta(
    dom: &crate::dom::Dom,
    tree: &crate::box_tree::LogicalBoxTree,
    box_id: BoxId,
) -> (bool, Option<String>) {
    collect_warichu_inline_meta_depth(dom, tree, box_id, 0)
}

fn collect_warichu_inline_meta_depth(
    dom: &crate::dom::Dom,
    tree: &crate::box_tree::LogicalBoxTree,
    box_id: BoxId,
    depth: usize,
) -> (bool, Option<String>) {
    if depth >= super::MAX_LAYOUT_DEPTH {
        return (false, None);
    }
    let b = tree.get(box_id);
    let tag = b.tag.as_deref().unwrap_or("");
    let mut has_bold = b.style.font_weight >= 600 || matches!(tag, "b" | "strong");
    let mut href = if tag == "a" {
        b.dom_node
            .and_then(|nid| dom.attr(nid, "href"))
            .map(str::to_owned)
    } else {
        None
    };
    for &cid in &b.children {
        let (cb, ch) = collect_warichu_inline_meta_depth(dom, tree, cid, depth + 1);
        has_bold |= cb;
        if href.is_none() {
            href = ch;
        }
    }
    (has_bold, href)
}
