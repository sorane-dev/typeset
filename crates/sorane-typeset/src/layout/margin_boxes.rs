// SPDX-License-Identifier: MIT OR Apache-2.0

//! CSS Paged Media margin-box evaluation, running strings/elements, generated content resolution,
//! and final [`FragmentTree`] assembly.

use std::collections::BTreeMap;

use crate::{
    box_tree::LayoutBox,
    css::{MarginBoxType, values::ContentItem},
    inline::{InlineSpan, PaintColor, layout_inline_spans, parse_css_paint_color},
    style::{
        BorderStyle, MarginBoxDecorations, OverprintMode, RunningFit, TextAlign,
        TextCombineUpright, TextOrientation, VerticalAlign, WritingMode,
    },
};

use super::{
    AnchorCounterMap, Paginator,
    page_state::CompletedPage,
    scale_vertical_items_font_size,
    types::{
        self, AnchorText, ConvergenceInfo, DecodedImageData, DrawItem, FragmentTree, RectPt,
        RunningElementData, SemanticTag, TaggedDrawItem, decode_image_data_uri,
        emit_css_background_image_in_box, eval_margin_box_spans, make_rect_item,
        push_decorated_run, push_styled_line, resolve_target_id, split_top_level_commas,
    },
};

impl<'a> Paginator<'a> {
    pub(in crate::layout) fn resolve_generated_quote_text(
        &mut self,
        b: &LayoutBox,
        quote_depth: &mut usize,
    ) -> Option<String> {
        let raw = b.style.content_raw()?.to_owned();
        let pairs = b.style.quotes();
        let mut out = String::new();
        let mut parser = cssparser::Parser::new(&raw);
        while !parser.is_exhausted() {
            let Ok(tok) = parser.next().cloned() else {
                break;
            };
            match tok {
                cssparser::Token::QuotedString(s) => out.push_str(&s),
                cssparser::Token::Ident(id) => match id.to_ascii_lowercase().as_str() {
                    "open-quote" => {
                        if !pairs.is_empty() {
                            let idx = (*quote_depth).min(pairs.len() - 1);
                            out.push_str(&pairs[idx].0);
                        }
                        *quote_depth += 1;
                    }
                    "close-quote" => {
                        *quote_depth = quote_depth.saturating_sub(1);
                        if !pairs.is_empty() {
                            let idx = (*quote_depth).min(pairs.len() - 1);
                            out.push_str(&pairs[idx].1);
                        }
                    }
                    "no-open-quote" => {
                        *quote_depth += 1;
                    }
                    "no-close-quote" => {
                        *quote_depth = quote_depth.saturating_sub(1);
                    }
                    _ => {}
                },
                cssparser::Token::Function(name) => {
                    let mut buf = String::new();
                    buf.push_str(&name);
                    buf.push('(');
                    let _ = parser.parse_nested_block(|nested| {
                        while let Ok(nt) = nested.next() {
                            match nt {
                                cssparser::Token::QuotedString(s) => {
                                    buf.push('"');
                                    buf.push_str(s);
                                    buf.push('"');
                                }
                                cssparser::Token::Ident(s) => buf.push_str(s),
                                cssparser::Token::Comma => buf.push(','),
                                cssparser::Token::WhiteSpace(_) => buf.push(' '),
                                _ => {}
                            }
                        }
                        Ok::<(), cssparser::ParseError<()>>(())
                    });
                    buf.push(')');
                    if let crate::css::values::ContentValue::Items(items) =
                        crate::css::values::parse_content_value(&buf)
                    {
                        out.push_str(&self.eval_content_items_text(b, &items, None));
                    }
                }
                _ => {}
            }
        }
        Some(out)
    }

    pub(in crate::layout) fn resolve_target_counter(
        &mut self,
        target: &str,
        counter: &str,
        style: Option<&str>,
        b: &LayoutBox,
        fallback_href: Option<&str>,
    ) -> String {
        self.used_forward_refs = true;
        let Some(id) = resolve_target_id(target, b.dom_node, fallback_href, &self.doc.dom) else {
            return String::new();
        };
        if counter.eq_ignore_ascii_case("page") {
            let page_num = self.anchor_pages.get(&id).copied().unwrap_or(0);
            return self
                .counter_styles
                .format_representation(page_num as i32, style);
        }
        let Some(counters) = self.anchor_counters.get(&id) else {
            return String::new();
        };
        let val = counters
            .get(counter)
            .and_then(|stack| stack.last())
            .copied()
            .unwrap_or(0);
        self.counter_styles.format_representation(val, style)
    }

    pub(in crate::layout) fn resolve_target_counters(
        &mut self,
        target: &str,
        counter: &str,
        separator: &str,
        style: Option<&str>,
        b: &LayoutBox,
        fallback_href: Option<&str>,
    ) -> String {
        self.used_forward_refs = true;
        let Some(id) = resolve_target_id(target, b.dom_node, fallback_href, &self.doc.dom) else {
            return String::new();
        };
        let Some(counters) = self.anchor_counters.get(&id) else {
            return String::new();
        };
        let vals = counters
            .get(counter)
            .filter(|s| !s.is_empty())
            .map(Vec::as_slice)
            .unwrap_or(&[0]);
        vals.iter()
            .map(|&v| self.counter_styles.format_representation(v, style))
            .collect::<Vec<_>>()
            .join(separator)
    }

    pub(in crate::layout) fn eval_content_items_text(
        &mut self,
        b: &LayoutBox,
        items: &[ContentItem],
        content_text_override: Option<&str>,
    ) -> String {
        self.eval_content_items_text_inner(b, items, content_text_override, true, None)
    }

    pub(in crate::layout) fn eval_content_items_text_with_href(
        &mut self,
        b: &LayoutBox,
        items: &[ContentItem],
        content_text_override: Option<&str>,
        fallback_href: Option<&str>,
    ) -> String {
        self.eval_content_items_text_inner(b, items, content_text_override, true, fallback_href)
    }

    pub(super) fn eval_content_items_text_inner(
        &mut self,
        b: &LayoutBox,
        items: &[ContentItem],
        content_text_override: Option<&str>,
        allow_targets: bool,
        fallback_href: Option<&str>,
    ) -> String {
        let mut out = String::new();
        for item in items {
            match item {
                ContentItem::Text(t) => out.push_str(t),
                ContentItem::ContentText => {
                    if let Some(t) = content_text_override {
                        out.push_str(t);
                    } else {
                        out.push_str(types::collect_plain_text(self.tree, b.id).trim());
                    }
                }
                ContentItem::Attr { name, .. } => {
                    if let Some(val) = b.dom_node.and_then(|nid| self.doc.dom.attr(nid, name)) {
                        out.push_str(val);
                    }
                }
                ContentItem::Counter { name, style } => {
                    let val = match name.as_str() {
                        "page" => self.current.display_page_number as i32,
                        "pages" => {
                            self.used_forward_refs = true;
                            self.prev_total_pages.max(1) as i32
                        }
                        _ => self.counter_state.current_value(name),
                    };
                    out.push_str(
                        &self
                            .counter_styles
                            .format_representation(val, style.as_deref()),
                    );
                }
                ContentItem::Counters {
                    name,
                    separator,
                    style,
                } => {
                    let vals = self.counter_state.all_values(name);
                    let joined = vals
                        .iter()
                        .map(|&v| {
                            self.counter_styles
                                .format_representation(v, style.as_deref())
                        })
                        .collect::<Vec<_>>()
                        .join(separator);
                    out.push_str(&joined);
                }
                ContentItem::TargetText { target, content } if allow_targets => {
                    let text = self.resolve_target_text(target, content, b, fallback_href);
                    out.push_str(&text);
                }
                ContentItem::TargetCounter {
                    target,
                    counter,
                    style,
                } if allow_targets => {
                    let text = self.resolve_target_counter(
                        target,
                        counter,
                        style.as_deref(),
                        b,
                        fallback_href,
                    );
                    out.push_str(&text);
                }
                ContentItem::TargetCounters {
                    target,
                    counter,
                    separator,
                    style,
                } if allow_targets => {
                    let text = self.resolve_target_counters(
                        target,
                        counter,
                        separator,
                        style.as_deref(),
                        b,
                        fallback_href,
                    );
                    out.push_str(&text);
                }
                _ => {}
            }
        }
        out
    }

    pub(in crate::layout) fn apply_string_set(
        &mut self,
        b: &LayoutBox,
        plain_override: Option<&str>,
    ) {
        if b.style.string_set.is_empty() {
            return;
        }
        for entry in &b.style.string_set {
            let val = self.eval_content_items_text(b, &entry.value, plain_override);
            self.running_strings.insert(entry.name.clone(), val.clone());
            self.current
                .running_strings
                .entry(entry.name.clone())
                .or_default()
                .record(val);
        }
    }

    pub(in crate::layout) fn capture_running_element(&mut self, name: &str, b: &LayoutBox) {
        let mut spans = Vec::new();
        self.collect_running_element_spans(b, &mut spans);
        let text = spans
            .iter()
            .map(|s| s.text.as_str())
            .collect::<String>()
            .trim()
            .to_owned();
        let data = RunningElementData { text, spans };
        self.running_elements.insert(name.to_owned(), data.clone());
        self.current
            .running_elements
            .entry(name.to_owned())
            .or_default()
            .record(data);
    }

    pub(super) fn finalize(
        mut self,
    ) -> (
        FragmentTree,
        bool,
        BTreeMap<String, AnchorText>,
        AnchorCounterMap,
        Vec<types::TocEntry>,
    ) {
        self.flush_pending_break();
        let mut guard = 0usize;
        while (!self.deferred_footnotes.is_empty()
            || !self.deferred_top_floats.is_empty()
            || !self.deferred_bottom_floats.is_empty())
            && guard < 16
        {
            let pn = self.current.page_name.clone();
            self.start_new_page(pn, false);
            guard += 1;
        }
        if self.current.has_content || self.completed.is_empty() {
            let last = self.current.finish();
            self.completed.push(last);
        }
        let total_pages = self.completed.len();

        let mut pages = Vec::with_capacity(total_pages);
        for CompletedPage {
            fragment: mut page,
            master,
            running_strings,
            running_elements,
            page_counters,
            is_blank,
        } in self.completed
        {
            let mut prefix_items = Vec::new();
            let bleed = page.bleed_pt.max(0.0);
            let page_bg_rect = RectPt {
                x: -bleed,
                y: -bleed,
                w: page.size.width_pt + 2.0 * bleed,
                h: page.size.height_pt + 2.0 * bleed,
            };

            // 1a. Full-bleed `@page` solid background color.
            if let Some(bg_col_raw) = master.background_color.as_deref()
                && let Some(bg_col) = parse_css_paint_color(bg_col_raw)
                && bg_col.alpha() > 0
            {
                prefix_items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Rect {
                        rect: page_bg_rect,
                        fill: Some(bg_col),
                        stroke: None,
                    },
                });
            }

            // 1b. `@page` `background-image` (gradients, multi-layer backgrounds, full-bleed raster/SVG,
            // or legacy centered 72% SVG watermark when `background-size` is unspecified).
            if let Some(bg) = master.background_image.as_deref() {
                let bg_layers = split_top_level_commas(bg.trim());
                let is_legacy_svg_watermark = master.background_size.is_none()
                    && bg_layers.len() == 1
                    && !bg.to_ascii_lowercase().contains("linear-gradient(")
                    && bg.contains("data:image/svg+xml");
                if is_legacy_svg_watermark && let Some(uri_start) = bg.find("data:image/svg+xml") {
                    let rest = &bg[uri_start..];
                    let end = rest.find(['"', '\'', ')']).unwrap_or(rest.len());
                    if let Some(DecodedImageData::Svg(svg_bytes)) =
                        decode_image_data_uri(&rest[..end])
                    {
                        let wm_size = page.size.width_pt.min(page.size.height_pt) * 0.72;
                        let wm_rect = RectPt {
                            x: (page.size.width_pt - wm_size) * 0.5,
                            y: (page.size.height_pt - wm_size) * 0.5,
                            w: wm_size,
                            h: wm_size,
                        };
                        prefix_items.push(TaggedDrawItem {
                            tag: SemanticTag::Artifact,
                            item: DrawItem::Svg {
                                rect: wm_rect,
                                svg_bytes,
                            },
                        });
                    }
                } else {
                    let mut bg_draw_items = Vec::new();
                    emit_css_background_image_in_box(
                        &mut bg_draw_items,
                        page_bg_rect,
                        0.0,
                        bg,
                        master.background_size.as_deref(),
                        master.background_position.as_deref(),
                    );
                    for item in bg_draw_items {
                        prefix_items.push(TaggedDrawItem {
                            tag: SemanticTag::Artifact,
                            item,
                        });
                    }
                }
            }
            if !prefix_items.is_empty() {
                prefix_items.extend(page.items);
                page.items = prefix_items;
            }

            // 2. Evaluate all 16 CSS Paged Media margin boxes (top, bottom, corners, left, right).
            let content_w =
                (page.size.width_pt - page.margin_pt.left - page.margin_pt.right).max(72.0);
            let content_h =
                (page.size.height_pt - page.margin_pt.top - page.margin_pt.bottom).max(72.0);
            let box_decos = self.masters.resolve_margin_box_decorations(
                page.page_name.as_deref(),
                page.page_number,
                is_blank,
                self.rtl_progression,
            );
            let default_deco = MarginBoxDecorations::default();

            if page.page_counter_style.is_none() {
                for mb in master.margin_boxes.values() {
                    if let crate::css::values::ContentValue::Items(ref items) = mb.content {
                        for item in items {
                            if let ContentItem::Counter {
                                name,
                                style: Some(style),
                            } = item
                                && name == "page"
                            {
                                let trimmed = style.trim().to_ascii_lowercase();
                                if !trimmed.is_empty() {
                                    page.page_counter_style = Some(trimmed);
                                    break;
                                }
                            }
                        }
                    }
                    if page.page_counter_style.is_some() {
                        break;
                    }
                }
            }

            for (box_type, mb) in &master.margin_boxes {
                let deco = box_decos.get(box_type).unwrap_or(&default_deco);
                let (
                    slot_x,
                    slot_y,
                    slot_w,
                    slot_h,
                    default_align,
                    default_valign,
                    is_top_band,
                    is_bottom_band,
                ) = match box_type {
                    MarginBoxType::TopLeft => (
                        page.margin_pt.left,
                        0.0,
                        content_w,
                        page.margin_pt.top,
                        TextAlign::Left,
                        VerticalAlign::Middle,
                        true,
                        false,
                    ),
                    MarginBoxType::TopCenter => (
                        page.margin_pt.left,
                        0.0,
                        content_w,
                        page.margin_pt.top,
                        TextAlign::Center,
                        VerticalAlign::Middle,
                        true,
                        false,
                    ),
                    MarginBoxType::TopRight => (
                        page.margin_pt.left,
                        0.0,
                        content_w,
                        page.margin_pt.top,
                        TextAlign::Right,
                        VerticalAlign::Middle,
                        true,
                        false,
                    ),
                    MarginBoxType::BottomLeft => (
                        page.margin_pt.left,
                        page.size.height_pt - page.margin_pt.bottom,
                        content_w,
                        page.margin_pt.bottom,
                        TextAlign::Left,
                        VerticalAlign::Middle,
                        false,
                        true,
                    ),
                    MarginBoxType::BottomCenter => (
                        page.margin_pt.left,
                        page.size.height_pt - page.margin_pt.bottom,
                        content_w,
                        page.margin_pt.bottom,
                        TextAlign::Center,
                        VerticalAlign::Middle,
                        false,
                        true,
                    ),
                    MarginBoxType::BottomRight => (
                        page.margin_pt.left,
                        page.size.height_pt - page.margin_pt.bottom,
                        content_w,
                        page.margin_pt.bottom,
                        TextAlign::Right,
                        VerticalAlign::Middle,
                        false,
                        true,
                    ),
                    MarginBoxType::TopLeftCorner => (
                        0.0,
                        0.0,
                        page.margin_pt.left,
                        page.margin_pt.top,
                        TextAlign::Center,
                        VerticalAlign::Middle,
                        true,
                        false,
                    ),
                    MarginBoxType::TopRightCorner => (
                        page.size.width_pt - page.margin_pt.right,
                        0.0,
                        page.margin_pt.right,
                        page.margin_pt.top,
                        TextAlign::Center,
                        VerticalAlign::Middle,
                        true,
                        false,
                    ),
                    MarginBoxType::BottomLeftCorner => (
                        0.0,
                        page.size.height_pt - page.margin_pt.bottom,
                        page.margin_pt.left,
                        page.margin_pt.bottom,
                        TextAlign::Center,
                        VerticalAlign::Middle,
                        false,
                        true,
                    ),
                    MarginBoxType::BottomRightCorner => (
                        page.size.width_pt - page.margin_pt.right,
                        page.size.height_pt - page.margin_pt.bottom,
                        page.margin_pt.right,
                        page.margin_pt.bottom,
                        TextAlign::Center,
                        VerticalAlign::Middle,
                        false,
                        true,
                    ),
                    MarginBoxType::LeftTop => (
                        0.0,
                        page.margin_pt.top,
                        page.margin_pt.left,
                        content_h,
                        TextAlign::Center,
                        VerticalAlign::Top,
                        false,
                        false,
                    ),
                    MarginBoxType::LeftMiddle => (
                        0.0,
                        page.margin_pt.top,
                        page.margin_pt.left,
                        content_h,
                        TextAlign::Center,
                        VerticalAlign::Middle,
                        false,
                        false,
                    ),
                    MarginBoxType::LeftBottom => (
                        0.0,
                        page.margin_pt.top,
                        page.margin_pt.left,
                        content_h,
                        TextAlign::Center,
                        VerticalAlign::Bottom,
                        false,
                        false,
                    ),
                    MarginBoxType::RightTop => (
                        page.size.width_pt - page.margin_pt.right,
                        page.margin_pt.top,
                        page.margin_pt.right,
                        content_h,
                        TextAlign::Center,
                        VerticalAlign::Top,
                        false,
                        false,
                    ),
                    MarginBoxType::RightMiddle => (
                        page.size.width_pt - page.margin_pt.right,
                        page.margin_pt.top,
                        page.margin_pt.right,
                        content_h,
                        TextAlign::Center,
                        VerticalAlign::Middle,
                        false,
                        false,
                    ),
                    MarginBoxType::RightBottom => (
                        page.size.width_pt - page.margin_pt.right,
                        page.margin_pt.top,
                        page.margin_pt.right,
                        content_h,
                        TextAlign::Center,
                        VerticalAlign::Bottom,
                        false,
                        false,
                    ),
                };

                let font_size_pt = mb.font_size_pt.unwrap_or(9.0);
                let paint = mb
                    .color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or_else(|| PaintColor::rgb(85, 85, 85));
                let bold = mb
                    .bold
                    .unwrap_or(matches!(box_type, MarginBoxType::TopCenter));
                let italic = deco.italic.unwrap_or(false);
                let letter_spacing_pt = deco.letter_spacing_pt.unwrap_or(0.0);
                let align = deco.text_align.unwrap_or(default_align);
                let spans = eval_margin_box_spans(
                    &mb.content,
                    &running_strings,
                    &running_elements,
                    &page_counters,
                    &self.counter_styles,
                    page.display_page_number,
                    total_pages,
                    font_size_pt,
                    bold,
                    italic,
                    deco.font_family.as_deref(),
                    letter_spacing_pt,
                    paint.clone(),
                );
                let has_text_content = !spans.is_empty()
                    && !spans.iter().all(|s| {
                        s.text.trim().is_empty()
                            && s.inline_ruby.is_none()
                            && s.inline_math.is_none()
                    });
                let has_explicit_content =
                    !matches!(mb.content, crate::css::values::ContentValue::None);
                let has_border_only = has_explicit_content && deco.has_any_border();
                if !has_text_content && !has_border_only {
                    continue;
                }

                let is_side_band = matches!(
                    box_type,
                    MarginBoxType::LeftTop
                        | MarginBoxType::LeftMiddle
                        | MarginBoxType::LeftBottom
                        | MarginBoxType::RightTop
                        | MarginBoxType::RightMiddle
                        | MarginBoxType::RightBottom
                );
                let resolved_wm = deco.writing_mode.unwrap_or_else(|| {
                    if is_side_band && self.doc.reading_progression.is_vertical() {
                        self.doc.reading_progression
                    } else {
                        WritingMode::HorizontalTb
                    }
                });

                if resolved_wm.is_vertical() && has_text_content {
                    let orientation = deco.text_orientation.unwrap_or(TextOrientation::Mixed);
                    let tcy_mode = deco
                        .text_combine_upright
                        .unwrap_or(TextCombineUpright::None);
                    let mut v_items: Vec<crate::vertical::VerticalInlineItem> = Vec::new();
                    for sp in &spans {
                        if sp.text.is_empty() {
                            continue;
                        }
                        let sp_paint = sp.effective_paint();
                        let sp_rgba = sp_paint.to_rgba_fallback();
                        let push_v_text =
                            |seg: &str, items: &mut Vec<crate::vertical::VerticalInlineItem>| {
                                if seg.is_empty() {
                                    return;
                                }
                                let raw = crate::vertical::VerticalInlineItem::Text {
                                    text: seg.to_owned(),
                                    font_size_pt: sp.font_size_pt,
                                    bold: sp.bold,
                                    mono: sp.mono,
                                    font_family: sp.font_family.clone(),
                                    color: sp_rgba,
                                    orientation,
                                    emphasis: None,
                                    href: None,
                                    footnote_call: None,
                                    underline: sp.underline,
                                    line_through: sp.line_through,
                                    inline_bg: None,
                                    letter_spacing_pt: sp.letter_spacing_pt,
                                };
                                items.push(crate::vertical::VerticalInlineItem::PrepressWrapped {
                                    paint: Some(sp_paint.clone()),
                                    inline_bg_paint: None,
                                    overprint: sp.overprint,
                                    processing_step: sp.processing_step.clone(),
                                    inner: Box::new(raw),
                                });
                            };
                        let push_v_tcy =
                            |seg: &str, items: &mut Vec<crate::vertical::VerticalInlineItem>| {
                                if seg.is_empty() {
                                    return;
                                }
                                let raw = crate::vertical::VerticalInlineItem::TateChuYoko {
                                    text: seg.to_owned(),
                                    font_size_pt: sp.font_size_pt,
                                    bold: sp.bold,
                                    color: sp_rgba,
                                    emphasis: None,
                                    href: None,
                                };
                                items.push(crate::vertical::VerticalInlineItem::PrepressWrapped {
                                    paint: Some(sp_paint.clone()),
                                    inline_bg_paint: None,
                                    overprint: sp.overprint,
                                    processing_step: sp.processing_step.clone(),
                                    inner: Box::new(raw),
                                });
                            };
                        match tcy_mode {
                            TextCombineUpright::All => push_v_tcy(sp.text.trim(), &mut v_items),
                            TextCombineUpright::Digits(max_digits) => {
                                let max_d = usize::from(max_digits.clamp(2, 4));
                                let bytes = sp.text.as_bytes();
                                let mut pos = 0usize;
                                let mut text_start = 0usize;
                                while pos < bytes.len() {
                                    if bytes[pos].is_ascii_digit() {
                                        let d_start = pos;
                                        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                                            pos += 1;
                                        }
                                        let d_len = pos - d_start;
                                        if (1..=max_d).contains(&d_len) {
                                            push_v_text(
                                                &sp.text[text_start..d_start],
                                                &mut v_items,
                                            );
                                            push_v_tcy(&sp.text[d_start..pos], &mut v_items);
                                            text_start = pos;
                                        }
                                    } else {
                                        pos += 1;
                                    }
                                }
                                push_v_text(&sp.text[text_start..], &mut v_items);
                            }
                            TextCombineUpright::None => push_v_text(&sp.text, &mut v_items),
                        }
                    }

                    let inner_x = slot_x + deco.padding_pt.left;
                    let inner_w = (slot_w - deco.padding_pt.left - deco.padding_pt.right).max(12.0);
                    let inner_y = slot_y + deco.padding_pt.top;
                    let inner_h = (slot_h - deco.padding_pt.top - deco.padding_pt.bottom).max(24.0);
                    let v_policy = crate::vertical::VerticalTextPolicy {
                        line_break: crate::style::LineBreak::Strict,
                        ..Default::default()
                    };
                    let mut v_lines = crate::vertical::layout_vertical_items_with_policy(
                        &v_items,
                        inner_h,
                        v_policy,
                        crate::style::HangingPunctuation::None,
                        1.4,
                        crate::vertical::VerticalLayoutOptions::default(),
                        self.fonts,
                    );
                    if deco.running_fit != RunningFit::None && v_lines.len() > 1 {
                        let raw_v = crate::vertical::layout_vertical_items_with_policy(
                            &v_items,
                            10_000.0,
                            v_policy,
                            crate::style::HangingPunctuation::None,
                            1.4,
                            crate::vertical::VerticalLayoutOptions::default(),
                            self.fonts,
                        );
                        let raw_h = raw_v.first().map(|l| l.inline_size_pt).unwrap_or(0.0);
                        if raw_h > inner_h {
                            match deco.running_fit {
                                RunningFit::Shrink => {
                                    let scale = (inner_h / raw_h).clamp(0.70, 1.0);
                                    let mut scaled_items = v_items.clone();
                                    scale_vertical_items_font_size(&mut scaled_items, scale);
                                    v_lines = crate::vertical::layout_vertical_items_with_policy(
                                        &scaled_items,
                                        inner_h + 1.0,
                                        v_policy,
                                        crate::style::HangingPunctuation::None,
                                        1.4,
                                        crate::vertical::VerticalLayoutOptions::default(),
                                        self.fonts,
                                    );
                                }
                                RunningFit::Ellipsis => {
                                    let full: String =
                                        spans.iter().map(|s| s.text.as_str()).collect();
                                    let chars: Vec<char> = full.chars().collect();
                                    let mut hi = chars.len();
                                    while hi > 1 {
                                        hi -= 1;
                                        let mut cand: String = chars[..hi].iter().collect();
                                        cand.push('…');
                                        let test_item = vec![
                                            crate::vertical::VerticalInlineItem::PrepressWrapped {
                                                paint: Some(paint.clone()),
                                                inline_bg_paint: None,
                                                overprint: OverprintMode::Auto,
                                                processing_step: None,
                                                inner: Box::new(
                                                    crate::vertical::VerticalInlineItem::Text {
                                                        text: cand,
                                                        font_size_pt,
                                                        bold,
                                                        mono: false,
                                                        font_family: deco.font_family.clone(),
                                                        color: paint.to_rgba_fallback(),
                                                        orientation,
                                                        emphasis: None,
                                                        href: None,
                                                        footnote_call: None,
                                                        underline: false,
                                                        line_through: false,
                                                        inline_bg: None,
                                                        letter_spacing_pt,
                                                    },
                                                ),
                                            },
                                        ];
                                        let fitted =
                                            crate::vertical::layout_vertical_items_with_policy(
                                                &test_item,
                                                inner_h,
                                                v_policy,
                                                crate::style::HangingPunctuation::None,
                                                1.4,
                                                crate::vertical::VerticalLayoutOptions::default(),
                                                self.fonts,
                                            );
                                        if fitted.len() <= 1 {
                                            v_lines = fitted;
                                            break;
                                        }
                                    }
                                }
                                RunningFit::None => {}
                            }
                        }
                    }

                    if !v_lines.is_empty() {
                        let total_block_w: f32 = v_lines.iter().map(|l| l.line_pitch_pt).sum();
                        let block_left = match align {
                            TextAlign::Left | TextAlign::Start => inner_x,
                            TextAlign::Right | TextAlign::End => {
                                inner_x + (inner_w - total_block_w).max(0.0)
                            }
                            TextAlign::Center | TextAlign::Justify => {
                                inner_x + (inner_w - total_block_w) * 0.5
                            }
                        };
                        let valign = deco.vertical_align.unwrap_or(default_valign);

                        if let Some(fill) = mb
                            .background_color
                            .as_deref()
                            .and_then(parse_css_paint_color)
                        {
                            let max_col_h = v_lines
                                .iter()
                                .map(|l| l.inline_size_pt)
                                .fold(0.0_f32, f32::max);
                            let top_off = match valign {
                                VerticalAlign::Top | VerticalAlign::Baseline => 0.0,
                                VerticalAlign::Middle => ((inner_h - max_col_h) * 0.5).max(0.0),
                                VerticalAlign::Bottom => (inner_h - max_col_h).max(0.0),
                            };
                            let pad = font_size_pt * 0.35;
                            page.items.push(TaggedDrawItem {
                                item: make_rect_item(
                                    RectPt {
                                        x: block_left - pad,
                                        y: inner_y + top_off - pad,
                                        w: total_block_w + 2.0 * pad,
                                        h: max_col_h + 2.0 * pad,
                                    },
                                    0.0,
                                    Some(fill),
                                    None,
                                ),
                                tag: SemanticTag::Artifact,
                            });
                        }

                        let mut col_cursor = if resolved_wm == WritingMode::VerticalLr {
                            block_left
                        } else {
                            block_left + total_block_w
                        };
                        for line in &v_lines {
                            let col_center_x = if resolved_wm == WritingMode::VerticalLr {
                                let cx = col_cursor + line.line_pitch_pt * 0.5;
                                col_cursor += line.line_pitch_pt;
                                cx
                            } else {
                                let cx = col_cursor - line.line_pitch_pt * 0.5;
                                col_cursor -= line.line_pitch_pt;
                                cx
                            };
                            let top_y = inner_y
                                + match valign {
                                    VerticalAlign::Top | VerticalAlign::Baseline => 0.0,
                                    VerticalAlign::Middle => {
                                        ((inner_h - line.inline_size_pt) * 0.5).max(0.0)
                                    }
                                    VerticalAlign::Bottom => {
                                        (inner_h - line.inline_size_pt).max(0.0)
                                    }
                                };
                            for run in &line.runs {
                                let run_paint = run.effective_paint();
                                if run_paint.alpha() == 0 {
                                    continue;
                                }
                                page.items.push(TaggedDrawItem {
                                    tag: SemanticTag::Artifact,
                                    item: DrawItem::TextRun {
                                        x: col_center_x + run.cross_offset_pt,
                                        baseline_y: top_y + run.inline_offset_pt,
                                        font_id: run.font_id,
                                        font_size_pt: run.font_size_pt,
                                        color: run_paint,
                                        text: run.text.clone(),
                                        glyphs: run.glyphs.clone(),
                                        advance_pt: run.advance_pt,
                                        rotation_deg: run.rotation_deg,
                                        href: None,
                                        font_variations: Vec::new(),
                                        lang: None,
                                    },
                                });
                            }
                        }
                    }
                } else {
                    let inner_x = slot_x + deco.padding_pt.left;
                    let inner_w = (slot_w - deco.padding_pt.left - deco.padding_pt.right).max(12.0);
                    let lines = if has_text_content {
                        let initial =
                            layout_inline_spans(&spans, inner_w, align, Some(1.2), self.fonts);
                        if deco.running_fit != RunningFit::None && initial.len() > 1 {
                            let raw_lines = layout_inline_spans(
                                &spans,
                                10_000.0,
                                TextAlign::Left,
                                Some(1.2),
                                self.fonts,
                            );
                            let raw_w = raw_lines.first().map(|l| l.inline_size_pt).unwrap_or(0.0);
                            if raw_w > inner_w {
                                match deco.running_fit {
                                    RunningFit::Shrink => {
                                        let scale = (inner_w / raw_w).clamp(0.70, 1.0);
                                        let mut fitted_spans = spans.clone();
                                        for sp in &mut fitted_spans {
                                            sp.font_size_pt = (sp.font_size_pt * scale).max(4.0);
                                            sp.letter_spacing_pt *= scale;
                                        }
                                        layout_inline_spans(
                                            &fitted_spans,
                                            inner_w + 1.0,
                                            align,
                                            Some(1.2),
                                            self.fonts,
                                        )
                                    }
                                    RunningFit::Ellipsis => {
                                        let full: String =
                                            spans.iter().map(|s| s.text.as_str()).collect();
                                        let chars: Vec<char> = full.chars().collect();
                                        let template =
                                            spans.first().cloned().unwrap_or_else(|| {
                                                InlineSpan::plain_paint(
                                                    String::new(),
                                                    font_size_pt,
                                                    bold,
                                                    false,
                                                    paint.clone(),
                                                )
                                            });
                                        let mut best = initial;
                                        let mut hi = chars.len();
                                        while hi > 1 {
                                            hi -= 1;
                                            let mut cand: String = chars[..hi].iter().collect();
                                            cand.push('…');
                                            let mut sp = template.clone();
                                            sp.text = cand;
                                            let fitted = layout_inline_spans(
                                                &[sp],
                                                inner_w,
                                                align,
                                                Some(1.2),
                                                self.fonts,
                                            );
                                            if fitted.len() <= 1 {
                                                best = fitted;
                                                break;
                                            }
                                        }
                                        best
                                    }
                                    RunningFit::None => initial,
                                }
                            } else {
                                initial
                            }
                        } else {
                            initial
                        }
                    } else {
                        Vec::new()
                    };

                    let total_lines_h: f32 = lines.iter().map(|l| l.line_height_pt).sum();
                    let first_baseline_y = if lines.len() == 1
                        && deco.vertical_align.is_none()
                        && deco.padding_pt.top == 0.0
                        && deco.padding_pt.bottom == 0.0
                        && (is_top_band || is_bottom_band)
                    {
                        if is_top_band {
                            (page.margin_pt.top * 0.55).max(font_size_pt + 2.0)
                        } else {
                            page.size.height_pt - (page.margin_pt.bottom * 0.45).max(10.0)
                        }
                    } else {
                        let avail_h =
                            (slot_h - deco.padding_pt.top - deco.padding_pt.bottom).max(0.0);
                        let top_offset = match deco.vertical_align.unwrap_or(default_valign) {
                            VerticalAlign::Top | VerticalAlign::Baseline => 0.0,
                            VerticalAlign::Middle => ((avail_h - total_lines_h) * 0.5).max(0.0),
                            VerticalAlign::Bottom => (avail_h - total_lines_h).max(0.0),
                        };
                        let first_ascent =
                            lines.first().map_or(font_size_pt * 0.85, |l| l.ascent_pt);
                        slot_y + deco.padding_pt.top + top_offset + first_ascent
                    };

                    if let Some(fill) = mb
                        .background_color
                        .as_deref()
                        .and_then(parse_css_paint_color)
                        && !lines.is_empty()
                    {
                        let mut min_left = f32::INFINITY;
                        let mut max_right = f32::NEG_INFINITY;
                        for line in &lines {
                            if let (Some(first), Some(last)) = (line.runs.first(), line.runs.last())
                            {
                                min_left = min_left.min(first.inline_offset_pt);
                                max_right = max_right.max(last.inline_offset_pt + last.advance_pt);
                            }
                        }
                        if min_left.is_finite() && max_right.is_finite() {
                            let pad_h = font_size_pt * 0.45;
                            let first_ascent = lines[0].ascent_pt;
                            let last_descent = lines.last().map_or(0.0, |l| l.descent_pt);
                            let rect = RectPt {
                                x: inner_x + min_left - pad_h,
                                y: first_baseline_y - first_ascent,
                                w: (max_right - min_left) + 2.0 * pad_h,
                                h: total_lines_h - lines[0].line_height_pt
                                    + first_ascent
                                    + last_descent,
                            };
                            page.items.push(TaggedDrawItem {
                                item: make_rect_item(rect, 0.0, Some(fill), None),
                                tag: SemanticTag::Artifact,
                            });
                        }
                    }

                    let mut cur_baseline = first_baseline_y;
                    for line in &lines {
                        for run in &line.runs {
                            push_decorated_run(
                                &mut page.items,
                                run,
                                inner_x,
                                cur_baseline,
                                &SemanticTag::Artifact,
                            );
                        }
                        cur_baseline += line.line_height_pt;
                    }
                }

                if deco.has_any_border() {
                    let rule_top = if is_bottom_band {
                        slot_y + deco.padding_pt.top.max(4.0)
                    } else {
                        slot_y + deco.padding_pt.top
                    };
                    let rule_bottom = if is_top_band {
                        (slot_y + slot_h - deco.padding_pt.bottom.max(4.0)).max(rule_top + 1.0)
                    } else {
                        slot_y + slot_h - deco.padding_pt.bottom
                    };
                    let rule_left = slot_x;
                    let rule_right = slot_x + slot_w;
                    let edge_specs = [
                        (&deco.border_top, rule_left, rule_top, rule_right, rule_top),
                        (
                            &deco.border_right,
                            rule_right,
                            rule_top,
                            rule_right,
                            rule_bottom,
                        ),
                        (
                            &deco.border_bottom,
                            rule_left,
                            rule_bottom,
                            rule_right,
                            rule_bottom,
                        ),
                        (
                            &deco.border_left,
                            rule_left,
                            rule_top,
                            rule_left,
                            rule_bottom,
                        ),
                    ];
                    for (border_opt, x1, y1, x2, y2) in edge_specs {
                        if let Some(border) = border_opt
                            && border.width_pt > 0.0
                            && border.style != BorderStyle::None
                        {
                            let color = border
                                .color
                                .as_deref()
                                .and_then(parse_css_paint_color)
                                .unwrap_or_else(|| paint.clone());
                            let mut line_items = Vec::new();
                            push_styled_line(
                                &mut line_items,
                                x1,
                                y1,
                                x2,
                                y2,
                                &color,
                                border.width_pt,
                                border.style,
                            );
                            for item in line_items {
                                page.items.push(TaggedDrawItem {
                                    tag: SemanticTag::Artifact,
                                    item,
                                });
                            }
                        }
                    }
                }
            }

            pages.push(page);
        }

        let used_forward_refs = self.used_forward_refs;
        let collected_anchor_texts = self.collected_anchor_texts;
        let collected_anchor_counters = self.collected_anchor_counters;
        let collected_toc_entries = self.collected_toc_entries;
        (
            FragmentTree {
                diagnostics: self.diagnostics,
                pages,
                outlines: self.outlines,
                anchors: self.anchors,
                convergence: ConvergenceInfo::default(),
                index_entries: self.collected_index_entries,
                reading_progression: self.doc.reading_progression,
            },
            used_forward_refs,
            collected_anchor_texts,
            collected_anchor_counters,
            collected_toc_entries,
        )
    }
}
