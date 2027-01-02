// SPDX-License-Identifier: MIT OR Apache-2.0

//! Horizontal pagination for headings, paragraphs, code blocks, chrome containers, lists, and rules.

mod inline_collect;
mod replaced;

use crate::{
    box_tree::{BoxId, BoxKind, LayoutBox, ReplacedKind},
    css::{selector::PseudoElement, values::ContentValue},
    inline::{
        ColorRgba, HorizontalTextPolicy, InlineLayoutOptions, InlineSpan, PaintColor, ShapedLine,
        layout_inline_spans, parse_css_paint_color,
    },
    math::{is_block_math_dom, is_block_math_xml},
    style::{BoxDecorationBreak, BreakInside, FootnotePolicy, TextAlign},
};

use inline_collect::InlineStyleCtx;

use super::{
    MAX_PAGES, Paginator,
    types::{
        ActiveContainerAxis, BgImageSpec, ContainerChromeSpec, DrawItem, PreparedFootnote, RectPt,
        SemanticTag, TaggedDrawItem, collect_plain_text, make_box_chrome_items_with_bg,
        make_rect_item, push_decorated_run, push_styled_line, resolve_horizontal_box_bounds,
        resolve_line_height_mult,
    },
};

impl Paginator<'_> {
    /// Emit a shaped line directly at `self.current.cursor_y` without baseline-grid snapping
    /// (used for pre-positioned table cells and internal fixtures).
    pub(super) fn emit_shaped_line_raw(
        &mut self,
        line: &ShapedLine,
        x_origin: f32,
        tag: &SemanticTag,
    ) {
        let baseline_y = self.current.cursor_y + line.ascent_pt;
        for run in &line.runs {
            push_decorated_run(&mut self.current.items, run, x_origin, baseline_y, tag);
        }
        self.current.cursor_y += line.line_height_pt;
        self.current.has_content = true;
        self.current.mark_col_progress();
    }

    /// Compute `(top_y, baseline_y, next_cursor_y)` for `line` honoring the active CSS
    /// `line-grid` / `--sorane-baseline-grid` pitch and `line-snap` policy.
    pub(super) fn resolve_snapped_line_y(&self, line: &ShapedLine) -> (f32, f32, f32) {
        let natural_top = self.current.cursor_y;
        let natural_baseline = natural_top + line.ascent_pt;
        let natural_next = natural_top + line.line_height_pt;
        let Some(pitch) = self.baseline_grid_pt.filter(|p| *p >= 4.0) else {
            return (natural_top, natural_baseline, natural_next);
        };
        let origin_y = self.current.content_y();
        match self.active_line_snap {
            crate::style::LineSnap::None => (natural_top, natural_baseline, natural_next),
            crate::style::LineSnap::Baseline => {
                // First grid baseline sits at `origin_y + 0.75 * pitch` so typical body ascenders
                // fit cleanly inside the top content margin while every page/column shares identical
                // `origin_y + (0.75 + k) * pitch` registration coordinates.
                let first_base = origin_y + pitch * 0.75;
                let k = ((natural_baseline - first_base - 0.05) / pitch)
                    .ceil()
                    .max(0.0);
                let snapped_baseline = first_base + k * pitch;
                let snapped_top = snapped_baseline - line.ascent_pt;
                let next_y = (snapped_top + line.line_height_pt).max(natural_next);
                (snapped_top, snapped_baseline, next_y)
            }
            crate::style::LineSnap::Contain => {
                let row_idx = ((natural_top - origin_y - 0.05) / pitch).ceil().max(0.0);
                let row_top = origin_y + row_idx * pitch;
                let span_rows = ((line.line_height_pt - 0.05) / pitch).ceil().max(1.0);
                let band_h = span_rows * pitch;
                let centered_top = row_top + (band_h - line.line_height_pt).max(0.0) * 0.5;
                let snapped_baseline = centered_top + line.ascent_pt;
                (centered_top, snapped_baseline, row_top + band_h)
            }
        }
    }

    pub(super) fn emit_shaped_line(&mut self, line: &ShapedLine, x_origin: f32, tag: &SemanticTag) {
        let mut eff_x = x_origin;
        let (_top_y, mut baseline_y, mut next_cursor_y) = self.resolve_snapped_line_y(line);
        if self.baseline_grid_pt.is_some()
            && self.active_line_snap != crate::style::LineSnap::None
            && self.current.has_content
            && next_cursor_y - self.current.cursor_y > self.current.remaining_h() + 0.5
        {
            let old_cx = self.current.content_x();
            self.advance_column_or_page();
            eff_x += self.current.content_x() - old_cx;
            let (_t2, b2, n2) = self.resolve_snapped_line_y(line);
            baseline_y = b2;
            next_cursor_y = n2;
        }
        for run in &line.runs {
            push_decorated_run(&mut self.current.items, run, eff_x, baseline_y, tag);
        }
        self.current.cursor_y = next_cursor_y;
        self.current.has_content = true;
        self.current.mark_col_progress();
    }

    /// Estimate the vertical height (`pt`) required to keep a heading or `break-after: avoid`
    /// block visually attached to its next visible sibling (chained headings, tables, figures,
    /// code blocks, or body paragraphs honoring `orphans`).
    pub(super) fn estimate_following_keep_height(&self, box_id: BoxId, depth: usize) -> f32 {
        let cap = (self.current.content_h() * 0.45).max(36.0);
        if depth >= 3 {
            return 28.0_f32.min(cap);
        }
        let next_id = self.next_visible_sibling.get(box_id.0).copied().flatten();
        let Some(next_id) = next_id else {
            return 28.0_f32.min(cap);
        };
        // Section wrappers often start with another heading. Account for
        // that heading and its own keep instead of estimating two body lines.
        let wrapper = self.tree.get(next_id);
        let next_id = if wrapper.tag.as_deref() == Some("section")
            && let Some(&first) = wrapper.children.iter().find(|&&id| {
                !matches!(&self.tree.get(id).kind, BoxKind::Text(text) if text.trim().is_empty())
            })
            && self.is_heading(first)
        {
            first
        } else {
            next_id
        };
        let next = self.tree.get(next_id);
        let next_fs = next.style.font_size_pt.clamp(6.0, 48.0);
        let next_lh = resolve_line_height_mult(next.style.line_height.as_deref(), next_fs, 1.5);
        let next_mt = next
            .style
            .margin
            .block_start
            .to_pt(next_fs, 12.0, None)
            .unwrap_or(0.0)
            .clamp(0.0, 48.0);
        let next_mb = next
            .style
            .margin
            .block_end
            .to_pt(next_fs, 12.0, None)
            .unwrap_or(4.0)
            .clamp(0.0, 36.0);
        let next_tag = next.tag.as_deref().unwrap_or("");

        let est = if self.is_heading(next_id)
            || next.style.break_after == crate::style::BreakValue::Avoid
        {
            let h_self = next_mt + next_fs * 1.45 + next_mb;
            h_self + self.estimate_following_keep_height(next_id, depth + 1)
        } else if matches!(next.kind, BoxKind::Table) {
            next_mt + 76.0
        } else if matches!(next.kind, BoxKind::Replaced(_)) || next_tag == "figure" {
            next_mt + 96.0
        } else if next_tag == "pre" {
            next_mt + 56.0
        } else {
            let orphan_lines = f32::from(next.style.orphans.clamp(2, 4));
            next_mt + (orphan_lines * next_fs * next_lh).max(28.0)
        };
        est.clamp(28.0, cap)
    }

    pub(super) fn layout_heading(&mut self, b: &LayoutBox, level: u8, indent_pt: f32) {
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

        // Honor cascaded CSS typography (`font-size`, `font-weight`, `font-style`, `line-height`,
        // `color`, `margin`, `padding`, `border-bottom`, `background-color`) and preserve inline
        // styled children (`<em>`, `<code>`, `<ruby>`, `<span style="color:...">`) inside headings.
        let font_size = b.style.font_size_pt.clamp(6.0, 96.0);
        let heading_ctx = InlineStyleCtx::from_style(&b.style);
        let heading_bold = heading_ctx.bold;
        let heading_italic = heading_ctx.italic;
        let heading_mono = heading_ctx.mono;
        self.quote_depth = 0;
        let mut spans = Vec::new();
        for &cid in &b.children {
            self.collect_inline_spans_styled(cid, &mut spans, &heading_ctx);
        }
        if spans.is_empty() {
            let paint = b
                .style
                .color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or(PaintColor::BLACK);
            let mut span = InlineSpan::plain_paint(
                display_title.clone(),
                font_size,
                heading_bold,
                heading_mono,
                paint,
            );
            span.italic = heading_italic;
            span.font_family = b.style.font_family.clone();
            span.font_features = b.style.resolved_font_features();
            span.letter_spacing_pt = b.style.letter_spacing_pt;
            spans.push(span);
        }

        let avail_w = (self.effective_content_w() - indent_pt).max(72.0);
        let (box_x, box_w) =
            resolve_horizontal_box_bounds(&b.style, self.current.content_x() + indent_pt, avail_w);
        let pad_top = b
            .style
            .padding
            .block_start
            .to_pt(font_size, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let pad_bottom = b
            .style
            .padding
            .block_end
            .to_pt(font_size, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let pad_left = b
            .style
            .padding
            .inline_start
            .to_pt(font_size, 12.0, Some(box_w))
            .unwrap_or(0.0)
            .max(0.0);
        let pad_right = b
            .style
            .padding
            .inline_end
            .to_pt(font_size, 12.0, Some(box_w))
            .unwrap_or(0.0)
            .max(0.0);
        let max_w = (box_w - pad_left - pad_right).max(24.0);
        let lh_mult = resolve_line_height_mult(b.style.line_height.as_deref(), font_size, 1.3);
        let jidori_target_w = b
            .style
            .jidori()
            .map(|chars| (f32::from(chars) * font_size).min(max_w).max(font_size));
        let layout_w = jidori_target_w.unwrap_or(max_w);
        let (eff_align, eff_align_last) = if jidori_target_w.is_some() {
            (TextAlign::Justify, crate::style::TextAlignLast::Justify)
        } else {
            (b.style.text_align, b.style.text_align_last)
        };
        let mut lines = crate::inline::layout_inline_spans_with_widow_session(
            &spans,
            layout_w,
            InlineLayoutOptions {
                align: eff_align,
                align_last: eff_align_last,
                line_height_override: Some(lh_mult),
                first_line_indent_pt: 0.0,
            },
            HorizontalTextPolicy::from(&b.style),
            b.style.widow_chars(),
            &mut self.shaping.borrow_mut(),
        );
        if let Some(target_w) = jidori_target_w {
            shift_jidori_lines(&mut lines, max_w, target_w, b.style.text_align);
        }
        let text_h: f32 = lines.iter().map(|l| l.line_height_pt).sum();
        let border_bottom_w = b.style.border_width.block_end.max(0.0);
        let block_h = pad_top + text_h + pad_bottom + border_bottom_w;

        let gyodori_lines = b.style.gyodori();
        let default_top = match level {
            1 => 14.0,
            2 => 11.0,
            _ => 8.0,
        };
        let raw_top_gap = b
            .style
            .margin
            .block_start
            .to_pt(font_size, 12.0, None)
            .unwrap_or(if gyodori_lines.is_some() {
                0.0
            } else {
                default_top
            })
            .clamp(0.0, 72.0);
        let top_gap = if self.current.has_content {
            raw_top_gap
        } else {
            0.0
        };
        let default_bottom: f32 = if level == 1 { 6.0 } else { 3.0 };
        let est_bottom_gap = if gyodori_lines.is_some() {
            0.0
        } else {
            b.style
                .margin
                .block_end
                .to_pt(font_size, 12.0, None)
                .map(|m| m.min(default_bottom.max(m * 0.5)))
                .unwrap_or(default_bottom)
                .clamp(0.0, 48.0)
        };
        let follow_h = self.estimate_following_keep_height(b.id, 0);

        let gyodori_band = if let Some(n_lines) = gyodori_lines {
            let grid_unit = self.resolve_horizontal_grid_unit();
            let band_h = (f32::from(n_lines) * grid_unit).max(block_h);
            let origin_y = self.current.content_y();
            let mut band_top = if self.baseline_grid_pt.is_some() {
                let row_idx = ((self.current.cursor_y + top_gap - origin_y - 0.05) / grid_unit)
                    .ceil()
                    .max(0.0);
                origin_y + row_idx * grid_unit
            } else {
                self.current.cursor_y + top_gap
            };
            let needed_h = ((band_top - self.current.cursor_y) + band_h + follow_h)
                .min(self.current.content_h() * 0.85);
            if self.current.has_content && self.current.remaining_h() < needed_h {
                self.advance_column_or_page();
                band_top = self.current.content_y();
            }
            let at_page_or_col_start = (band_top - self.current.content_y()).abs() < 0.5;
            let raw_lead = (band_h - block_h).max(0.0) * 0.5;
            let (eff_lead, eff_band_h) =
                if at_page_or_col_start && b.style.gyodori_trim() && raw_lead > 0.01 {
                    let trimmed_rows = (raw_lead / grid_unit).ceil().max(1.0);
                    let trimmed_h = (trimmed_rows * grid_unit).min(band_h - block_h);
                    (0.0, (band_h - trimmed_h).max(block_h))
                } else {
                    (raw_lead, band_h)
                };
            self.current.cursor_y = band_top;
            Some((band_top, eff_band_h, eff_lead))
        } else {
            let needed_h = (top_gap + block_h + est_bottom_gap + follow_h)
                .min(self.current.content_h() * 0.85);
            if self.current.has_content && self.current.remaining_h() < needed_h {
                self.advance_column_or_page();
            } else {
                self.current.cursor_y += top_gap;
            }
            None
        };
        self.update_anchor(b);
        self.record_toc_heading(b, level, &prefix, &plain_title);

        // Update running strings (e.g. `h1 { string-set: doc-title content(text); }`).
        self.apply_string_set(b, Some(&plain_title));

        let box_top_y = if let Some((band_top, _band_h, lead)) = gyodori_band {
            band_top + lead
        } else {
            self.current.cursor_y
        };
        self.record_bookmark_if_needed(b, Some(level), &plain_title, &prefix, &suffix, box_top_y);

        let is_visible = b.style.visibility() == crate::style::Visibility::Visible;
        let bg_fill = b
            .style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color);
        if is_visible && (bg_fill.is_some() || b.style.background_image.is_some()) {
            let radii = if b.style.border_radii_pt.iter().any(|&r| r > 0.0) {
                b.style.border_radii_pt
            } else {
                [b.style.border_radius_pt; 4]
            };
            for item in make_box_chrome_items_with_bg(
                RectPt {
                    x: box_x,
                    y: box_top_y,
                    w: box_w,
                    h: block_h,
                },
                radii,
                bg_fill,
                b.style
                    .background_image
                    .as_deref()
                    .map(|image| BgImageSpec {
                        image,
                        size: b.style.background_size(),
                        position: b.style.background_position(),
                        repeat: b.style.background_repeat(),
                    }),
                None,
                b.style.border_style,
            ) {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item,
                });
            }
        }
        if is_visible
            && b.style.border_width.inline_start > 0.0
            && let Some(bar_color) = b
                .style
                .border_inline_start_color
                .as_deref()
                .or(b.style.border_color.as_deref())
                .and_then(parse_css_paint_color)
        {
            let bw = b.style.border_width.inline_start.clamp(0.5, 12.0);
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::Line {
                    x1: box_x + bw * 0.5,
                    y1: box_top_y,
                    x2: box_x + bw * 0.5,
                    y2: box_top_y + block_h,
                    color: bar_color,
                    width_pt: bw,
                },
            });
        }

        let x_origin = box_x + pad_left;
        let tag = SemanticTag::Heading(level);
        if let Some((band_top, band_h, _)) = gyodori_band {
            let mut line_y = box_top_y + pad_top;
            for line in &lines {
                self.emit_line_at(line, x_origin, line_y, &tag);
                line_y += line.line_height_pt;
            }
            let rule_base_y = line_y + pad_bottom;
            if is_visible && border_bottom_w > 0.0 {
                let rule_color = b
                    .style
                    .border_color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or(PaintColor::rgb(180, 180, 180));
                let y = rule_base_y + border_bottom_w * 0.5;
                let mut line_items = Vec::new();
                push_styled_line(
                    &mut line_items,
                    box_x,
                    y,
                    box_x + box_w,
                    y,
                    &rule_color,
                    border_bottom_w,
                    b.style.border_style,
                );
                for item in line_items {
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item,
                    });
                }
            }
            self.current.cursor_y = band_top + band_h;
            self.current.mark_col_progress();
            return;
        }

        self.current.cursor_y += pad_top;
        for line in &lines {
            self.emit_shaped_line(line, x_origin, &tag);
        }
        self.current.cursor_y += pad_bottom;

        if is_visible && border_bottom_w > 0.0 {
            let rule_color = b
                .style
                .border_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or(PaintColor::rgb(180, 180, 180));
            let y = self.current.cursor_y + border_bottom_w * 0.5;
            let mut line_items = Vec::new();
            push_styled_line(
                &mut line_items,
                box_x,
                y,
                box_x + box_w,
                y,
                &rule_color,
                border_bottom_w,
                b.style.border_style,
            );
            for item in line_items {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item,
                });
            }
            self.current.cursor_y += border_bottom_w;
        }

        let default_bottom: f32 = if level == 1 { 6.0 } else { 3.0 };
        let bottom_gap = b
            .style
            .margin
            .block_end
            .to_pt(font_size, 12.0, None)
            .map(|m| m.min(default_bottom.max(m * 0.5)))
            .unwrap_or(default_bottom)
            .clamp(0.0, 48.0);
        self.current.cursor_y += bottom_gap;
        self.current.mark_col_progress();
    }

    pub(super) fn layout_paragraph_box(
        &mut self,
        b: &LayoutBox,
        tag: SemanticTag,
        indent_pt: f32,
        bold: bool,
        keep_with_next: bool,
    ) {
        let mut block_math_children = Vec::new();
        let mut only_block_math_or_ws = !b.children.is_empty();
        for &cid in &b.children {
            let child = self.tree.get(cid);
            match &child.kind {
                BoxKind::Replaced(ReplacedKind::MathMl { xml }) => {
                    let is_block = child
                        .dom_node
                        .map(|nid| is_block_math_dom(&self.doc.dom, nid))
                        .unwrap_or_else(|| is_block_math_xml(xml));
                    if is_block {
                        block_math_children.push((child.clone(), xml.clone()));
                    } else {
                        only_block_math_or_ws = false;
                        break;
                    }
                }
                BoxKind::Text(t) if t.trim().is_empty() => {}
                _ => {
                    only_block_math_or_ws = false;
                    break;
                }
            }
        }
        if only_block_math_or_ws && !block_math_children.is_empty() {
            let fs = b.style.font_size_pt.clamp(6.0, 48.0);
            let mt = b
                .style
                .margin
                .block_start
                .to_pt(fs, 12.0, None)
                .unwrap_or(0.0)
                .max(0.0);
            let mb = b
                .style
                .margin
                .block_end
                .to_pt(fs, 12.0, None)
                .unwrap_or(0.0)
                .max(0.0);
            if mt > 0.0 && self.current.has_content {
                self.current.cursor_y += mt;
            }
            self.update_anchor(b);
            for (child_box, xml) in &block_math_children {
                self.layout_display_math(child_box, xml, indent_pt);
            }
            if mb > 0.0 {
                self.current.cursor_y += mb;
            }
            self.current.mark_col_progress();
            return;
        }

        let first_letter_style = self.tree.first_letter_styles.get(&b.id).cloned();
        let leading_dropcap_child = if first_letter_style.is_none() {
            self.find_leading_dropcap_child(b)
        } else {
            None
        };

        let mut spans = Vec::new();
        if let Some((dc_id, _, _)) = &leading_dropcap_child {
            for &cid in &b.children {
                if cid == *dc_id {
                    continue;
                }
                self.collect_inline_spans(cid, &mut spans, bold, false, None, false);
            }
        } else {
            self.collect_inline_spans(b.id, &mut spans, bold, false, None, false);
        }
        if leading_dropcap_child.is_none()
            && spans.iter().all(|s| {
                s.text.trim().is_empty() && s.leader_pattern.is_none() && s.inline_math.is_none()
            })
        {
            self.emit_nested_visual_replaced(b.id, indent_pt);
            return;
        }
        let bg_fill = b
            .style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color);
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let avail_w = (self.effective_content_w() - indent_pt).max(72.0);
        let (box_x, max_w) =
            resolve_horizontal_box_bounds(&b.style, self.current.content_x() + indent_pt, avail_w);
        let eff_indent = (box_x - self.current.content_x()).max(indent_pt);
        let pad_start_pt = b
            .style
            .padding
            .inline_start
            .to_pt(fs, 12.0, Some(max_w))
            .unwrap_or(0.0)
            .max(0.0);
        let pad_end_pt = b
            .style
            .padding
            .inline_end
            .to_pt(fs, 12.0, Some(max_w))
            .unwrap_or(0.0)
            .max(0.0);
        let eff_indent = eff_indent + pad_start_pt;
        let max_w = (max_w - pad_start_pt - pad_end_pt).max(24.0);
        let line_height_mult = resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.45);
        let raw_first_indent = b
            .style
            .text_indent
            .and_then(|l| l.to_pt(fs, 12.0, Some(max_w)))
            .unwrap_or(0.0);
        let first_line_indent_pt = raw_first_indent.max(indent_pt - eff_indent);
        let mut mt = b
            .style
            .margin
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let mb = b
            .style
            .margin
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);

        let first_line_style = self.tree.first_line_styles.get(&b.id).cloned();

        if let Some((_, dc_text, dc_style)) = leading_dropcap_child {
            let fl_fs = dc_style.font_size_pt.clamp(6.0, 96.0);
            let fl_text = crate::style::apply_text_transform(&dc_text, dc_style.text_transform());
            let base_paint = b
                .style
                .color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(26, 26, 26));
            let fl_paint = dc_style
                .color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or(base_paint);
            let fl_span = self.build_dropcap_span(fl_text, &dc_style, fl_fs, false, fl_paint, None);
            self.place_dropcap_span(&fl_span, &dc_style, fl_fs, max_w, eff_indent, &mut mt, &tag);
        }

        if let Some(ref fl_style) = first_letter_style
            && let Some((span_idx, start_b, end_b)) = find_first_letter_span(&spans)
        {
            let fl_fs = fl_style.font_size_pt.clamp(6.0, 96.0);
            let raw_prefix = spans[span_idx].text[start_b..end_b].to_owned();
            let fl_text =
                crate::style::apply_text_transform(&raw_prefix, fl_style.text_transform());
            let fl_paint = fl_style
                .color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| spans[span_idx].effective_paint());
            let fl_span = self.build_dropcap_span(
                fl_text,
                fl_style,
                fl_fs,
                spans[span_idx].mono,
                fl_paint,
                spans[span_idx].font_family.as_deref(),
            );

            let trailing = spans[span_idx].text[end_b..].to_owned();
            let is_drop_cap = matches!(
                fl_style.float,
                crate::style::FloatValue::Left | crate::style::FloatValue::InlineStart
            );
            if is_drop_cap {
                spans[span_idx].text = trailing;
                if spans[span_idx].text.is_empty() {
                    spans.remove(span_idx);
                }
                self.place_dropcap_span(
                    &fl_span, fl_style, fl_fs, max_w, eff_indent, &mut mt, &tag,
                );
            } else {
                spans[span_idx].text = trailing;
                if spans[span_idx].text.is_empty() {
                    spans[span_idx] = fl_span;
                } else {
                    spans.insert(span_idx, fl_span);
                }
            }
        }

        // True L-shaped wraparound when `float: left | right` (including drop caps) overlaps the current Y band.
        if !self.current.inline_floats.is_empty() {
            let probe_y = if mt > 0.0 && self.current.has_content {
                self.current.cursor_y + mt
            } else {
                self.current.cursor_y
            };
            let (fl_left, fl_right, fl_bottom_opt) = self.current.inline_float_insets_at(probe_y);
            if let Some(fl_bottom) = fl_bottom_opt
                && (fl_left > 0.5 || fl_right > 0.5)
            {
                let narrow_w = (max_w - fl_left - fl_right).max(48.0);
                let policy = HorizontalTextPolicy::from(&b.style);
                let mut narrow_lines = crate::inline::layout_inline_spans_with_policy_session(
                    &spans,
                    narrow_w,
                    InlineLayoutOptions {
                        align: b.style.text_align,
                        align_last: b.style.text_align_last,
                        line_height_override: Some(line_height_mult),
                        first_line_indent_pt,
                    },
                    policy,
                    &mut self.shaping.borrow_mut(),
                );
                if narrow_lines.is_empty() {
                    return;
                }
                if let Some(ref fline) = first_line_style {
                    apply_first_line_style(
                        &mut narrow_lines[0],
                        fline,
                        &mut self.shaping.borrow_mut(),
                    );
                }
                if mt > 0.0 && self.current.has_content {
                    self.current.cursor_y += mt;
                }
                self.update_anchor(b);

                let mut beside_count = 0usize;
                let mut sim_y = self.current.cursor_y;
                for line in &narrow_lines {
                    if sim_y < fl_bottom - 0.5 {
                        beside_count += 1;
                        sim_y += line.line_height_pt;
                    } else {
                        break;
                    }
                }
                let beside_x = self.current.content_x() + eff_indent + fl_left;
                for line in &narrow_lines[..beside_count] {
                    if line.line_height_pt > self.current.remaining_h() && self.current.has_content
                    {
                        self.advance_column_or_page();
                    }
                    self.emit_shaped_line(line, beside_x, &tag);
                }
                if beside_count < narrow_lines.len() {
                    // Rebuild remaining spans from the overflow lines and flow at full width below float.
                    let mut rem_spans: Vec<InlineSpan> = Vec::new();
                    for (li, line) in narrow_lines[beside_count..].iter().enumerate() {
                        if li > 0
                            && let Some(last_sp) = rem_spans.last_mut()
                            && !last_sp.text.ends_with(' ')
                        {
                            last_sp.text.push(' ');
                        }
                        for run in &line.runs {
                            let mut sp = InlineSpan::plain_paint(
                                run.text.clone(),
                                run.font_size_pt,
                                false,
                                false,
                                PaintColor::Rgba(run.color),
                            );
                            sp.font_family = b.style.font_family.clone();
                            sp.font_features = b.style.resolved_font_features();
                            sp.href = run.href.clone();
                            sp.underline = run.underline;
                            sp.line_through = run.line_through;
                            sp.inline_bg = run.inline_bg.clone();
                            sp.inline_border = run.inline_border.clone();
                            rem_spans.push(sp);
                        }
                    }
                    let full_lines = crate::inline::layout_inline_spans_with_policy_session(
                        &rem_spans,
                        max_w,
                        InlineLayoutOptions {
                            align: b.style.text_align,
                            align_last: b.style.text_align_last,
                            line_height_override: Some(line_height_mult),
                            first_line_indent_pt: 0.0,
                        },
                        policy,
                        &mut self.shaping.borrow_mut(),
                    );
                    let full_x = self.current.content_x() + eff_indent;
                    for line in &full_lines {
                        if line.line_height_pt > self.current.remaining_h()
                            && self.current.has_content
                        {
                            self.advance_column_or_page();
                        }
                        self.emit_shaped_line(line, full_x, &tag);
                    }
                }
                let cy = self.current.cursor_y;
                self.current
                    .inline_floats
                    .retain(|fl| fl.bottom_y > cy + 0.5);
                if mb > 0.0 {
                    self.current.cursor_y += mb;
                }
                self.current.mark_col_progress();
                return;
            }
        }

        let para_fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let jidori_target_w = b
            .style
            .jidori()
            .map(|chars| (f32::from(chars) * para_fs).min(max_w).max(para_fs));
        let layout_w = jidori_target_w.unwrap_or(max_w);
        let (eff_align, eff_align_last) = if jidori_target_w.is_some() {
            (TextAlign::Justify, crate::style::TextAlignLast::Justify)
        } else {
            (b.style.text_align, b.style.text_align_last)
        };
        let mut lines = crate::inline::layout_inline_spans_with_widow_session(
            &spans,
            layout_w,
            InlineLayoutOptions {
                align: eff_align,
                align_last: eff_align_last,
                line_height_override: Some(line_height_mult),
                first_line_indent_pt,
            },
            HorizontalTextPolicy::from(&b.style),
            b.style.widow_chars(),
            &mut self.shaping.borrow_mut(),
        );
        if let Some(target_w) = jidori_target_w {
            shift_jidori_lines(&mut lines, max_w, target_w, b.style.text_align);
        }
        if lines.is_empty() {
            return;
        }
        if let Some(ref fline) = first_line_style {
            apply_first_line_style(&mut lines[0], fline, &mut self.shaping.borrow_mut());
        }
        if mt > 0.0 && self.current.has_content {
            self.current.cursor_y += mt;
        }
        let total_h: f32 = lines.iter().map(|l| l.line_height_pt).sum();
        if keep_with_next && self.current.has_content {
            let follow_h = self.estimate_following_keep_height(b.id, 0);
            let needed_h = (total_h + mb + follow_h).min(self.current.content_h() * 0.85);
            if self.current.remaining_h() < needed_h {
                self.advance_column_or_page();
            }
        }
        self.update_anchor(b);
        if let Some(fill) = bg_fill {
            let x = self.current.content_x() + eff_indent;
            let y = self.current.cursor_y;
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: make_rect_item(
                    RectPt {
                        x,
                        y,
                        w: max_w,
                        h: total_h,
                    },
                    b.style.border_radius_pt,
                    Some(fill),
                    None,
                ),
            });
        }
        self.emit_lines_paginated(
            &lines,
            eff_indent,
            &tag,
            b.style.orphans,
            b.style.widows,
            b.style.break_inside,
        );
        self.emit_nested_visual_replaced(b.id, indent_pt);
        self.current.cursor_y += if mb > 0.0 { mb } else { 5.0 };
        self.current.mark_col_progress();
    }

    pub(super) fn emit_lines_paginated(
        &mut self,
        lines: &[ShapedLine],
        indent_pt: f32,
        tag: &SemanticTag,
        orphans: u16,
        widows: u16,
        break_inside: BreakInside,
    ) {
        let has_footnotes = lines.iter().any(|l| !l.footnote_calls.is_empty());
        if !has_footnotes {
            let total_h: f32 = lines.iter().map(|l| l.line_height_pt).sum();
            if break_inside == BreakInside::Avoid
                && self.current.has_content
                && total_h <= self.current.content_h()
                && total_h > self.current.remaining_h()
            {
                self.advance_column_or_page();
            }

            let orphans_n = orphans.max(1) as usize;
            let widows_n = widows.max(1) as usize;
            let mut idx = 0usize;
            let mut orphan_deferred_idx: Option<usize> = None;
            while idx < lines.len() {
                if self.completed.len() >= MAX_PAGES {
                    break;
                }
                let line = &lines[idx];
                if line.line_height_pt > self.current.remaining_h() && self.current.has_content {
                    self.advance_column_or_page();
                    if self.completed.len() >= MAX_PAGES {
                        break;
                    }
                }
                let mut fit = 0usize;
                let mut used = 0.0_f32;
                while idx + fit < lines.len()
                    && used + lines[idx + fit].line_height_pt <= self.current.remaining_h()
                {
                    used += lines[idx + fit].line_height_pt;
                    fit += 1;
                }
                if fit == 0 {
                    fit = 1;
                }
                let remaining_after = lines.len() - (idx + fit);
                if remaining_after > 0 && self.current.has_content {
                    if fit < orphans_n && orphan_deferred_idx != Some(idx) {
                        orphan_deferred_idx = Some(idx);
                        self.advance_column_or_page();
                        continue;
                    }
                    if remaining_after < widows_n && fit > orphans_n {
                        fit = fit.saturating_sub(widows_n - remaining_after).max(1);
                    }
                }

                let x_origin = self.current.content_x() + indent_pt;
                for l in &lines[idx..idx + fit] {
                    self.emit_shaped_line(l, x_origin, tag);
                }
                idx += fit;
                if idx < lines.len() {
                    self.advance_column_or_page();
                }
            }
            return;
        }

        // Line-by-line placement when the block contains footnote calls (`float: footnote`).
        if break_inside == BreakInside::Avoid && self.current.has_content {
            let total_body_h: f32 = lines.iter().map(|l| l.line_height_pt).sum();
            if total_body_h <= self.current.content_h() && total_body_h > self.current.remaining_h()
            {
                self.advance_column_or_page();
            }
        }
        for line in lines {
            if self.completed.len() >= MAX_PAGES {
                break;
            }
            if line.footnote_calls.is_empty() {
                if line.line_height_pt > self.current.remaining_h() && self.current.has_content {
                    self.advance_column_or_page();
                }
                let x_origin = self.current.content_x() + indent_pt;
                self.emit_shaped_line(line, x_origin, tag);
                continue;
            }

            let mut sidenote_calls = Vec::new();
            let mut footnote_calls = Vec::new();
            for &(seq, fid) in &line.footnote_calls {
                if matches!(self.tree.get(fid).kind, BoxKind::Sidenote) {
                    sidenote_calls.push((seq, fid));
                } else {
                    footnote_calls.push((seq, fid));
                }
            }

            if footnote_calls.is_empty() {
                if line.line_height_pt > self.current.remaining_h() && self.current.has_content {
                    self.advance_column_or_page();
                }
                let anchor_y = self.current.cursor_y;
                let x_origin = self.current.content_x() + indent_pt;
                self.emit_shaped_line(line, x_origin, tag);
                for (seq, sid) in sidenote_calls {
                    if let Some(fallback) = self.place_sidenote(seq, sid, anchor_y) {
                        if fallback.height_pt <= self.current.remaining_h() {
                            self.current.push_footnote(fallback);
                        } else {
                            self.deferred_footnotes.push(fallback);
                        }
                    }
                }
                continue;
            }

            let notes: Vec<PreparedFootnote> = footnote_calls
                .iter()
                .map(|&(seq, fid)| self.prepare_footnote(seq, fid, self.current.page_content_w()))
                .collect();
            let note_refs: Vec<&PreparedFootnote> = notes.iter().collect();
            let delta_fn_h = (self.current.compute_footnote_area_height_with(&note_refs)
                - self.current.footnote_area_h)
                .max(0.0);
            let any_line_policy = notes
                .iter()
                .any(|n| matches!(n.policy, FootnotePolicy::Line | FootnotePolicy::Block));

            let anchor_y;
            if line.line_height_pt + delta_fn_h <= self.current.remaining_h() {
                anchor_y = self.current.cursor_y;
                let x_origin = self.current.content_x() + indent_pt;
                self.emit_shaped_line(line, x_origin, tag);
                for note in notes {
                    self.current.push_footnote(note);
                }
            } else if any_line_policy {
                if self.current.has_content {
                    let prev_w = self.current.page_content_w();
                    self.advance_column_or_page();
                    let new_w = self.current.page_content_w();
                    let placed_notes = if (new_w - prev_w).abs() > 1.0 {
                        notes
                            .iter()
                            .map(|n| self.prepare_footnote(n.seq, n.box_id, new_w))
                            .collect()
                    } else {
                        notes
                    };
                    for note in placed_notes {
                        self.current.push_footnote(note);
                    }
                    anchor_y = self.current.cursor_y;
                    let x_origin = self.current.content_x() + indent_pt;
                    self.emit_shaped_line(line, x_origin, tag);
                } else {
                    // Empty page: place both to guarantee termination.
                    anchor_y = self.current.cursor_y;
                    let x_origin = self.current.content_x() + indent_pt;
                    self.emit_shaped_line(line, x_origin, tag);
                    for note in notes {
                        self.current.push_footnote(note);
                    }
                }
            } else if line.line_height_pt <= self.current.remaining_h() {
                // `footnote-policy: auto`: keep body line here, defer notes to next page.
                anchor_y = self.current.cursor_y;
                let x_origin = self.current.content_x() + indent_pt;
                self.emit_shaped_line(line, x_origin, tag);
                self.deferred_footnotes.extend(notes);
            } else {
                if self.current.has_content {
                    self.advance_column_or_page();
                }
                anchor_y = self.current.cursor_y;
                let x_origin = self.current.content_x() + indent_pt;
                self.emit_shaped_line(line, x_origin, tag);
                for note in notes {
                    if note.height_pt <= self.current.remaining_h() {
                        self.current.push_footnote(note);
                    } else {
                        self.deferred_footnotes.push(note);
                    }
                }
            }

            for (seq, sid) in sidenote_calls {
                if let Some(fallback) = self.place_sidenote(seq, sid, anchor_y) {
                    if fallback.height_pt <= self.current.remaining_h() {
                        self.current.push_footnote(fallback);
                    } else {
                        self.deferred_footnotes.push(fallback);
                    }
                }
            }
        }
    }

    /// Place a `float: sidenote` box into the outer page margin aligned near `anchor_y`,
    /// advancing the per-side collision-avoidance tracker. Falls back to returning a
    /// [`PreparedFootnote`] when neither side margin has enough space (`>= 44 pt`) or the
    /// margin column is full at the page bottom.
    pub(super) fn place_sidenote(
        &mut self,
        seq: usize,
        box_id: BoxId,
        anchor_y: f32,
    ) -> Option<PreparedFootnote> {
        const GUTTER: f32 = 10.0;
        const EDGE_INSET: f32 = 10.0;
        const MIN_NOTE_W: f32 = 44.0;

        let master = &self.current.master;
        let right_avail = (master.margin_pt.right - GUTTER - EDGE_INSET).max(0.0);
        let left_avail = (master.margin_pt.left - GUTTER - EDGE_INSET).max(0.0);
        let is_verso = !self.rtl_progression && self.current.page_number.is_multiple_of(2);

        let side_slot: Option<(bool, f32, f32)> = if is_verso && left_avail >= MIN_NOTE_W {
            Some((true, EDGE_INSET, left_avail))
        } else if right_avail >= MIN_NOTE_W {
            Some((
                false,
                master.size.width_pt - master.margin_pt.right + GUTTER,
                right_avail,
            ))
        } else if left_avail >= MIN_NOTE_W {
            Some((true, EDGE_INSET, left_avail))
        } else {
            None
        };

        let Some((on_left, note_x, note_w)) = side_slot else {
            return Some(self.prepare_footnote(seq, box_id, self.current.page_content_w()));
        };

        let note = self.prepare_footnote(seq, box_id, note_w);
        let tracker_y = if on_left {
            self.current.sidenote_next_y_left
        } else {
            self.current.sidenote_next_y_right
        };
        let start_y = anchor_y.max(tracker_y).max(self.current.content_y());
        let max_bottom = self.current.content_y() + self.current.content_h();
        if start_y + note.height_pt > max_bottom + 2.0 {
            return Some(self.prepare_footnote(seq, box_id, self.current.page_content_w()));
        }

        let rule_w = (note_w * 0.35).min(24.0);
        self.current.items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: DrawItem::Line {
                x1: note_x,
                y1: start_y - 1.5,
                x2: note_x + rule_w,
                y2: start_y - 1.5,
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
        let next_y = cur_y + 6.0;
        if on_left {
            self.current.sidenote_next_y_left = next_y;
        } else {
            self.current.sidenote_next_y_right = next_y;
        }
        self.current.has_content = true;
        None
    }

    /// Emit non-MathML replaced descendants (`img`, `svg`) nested inside a paragraph or anonymous block.
    fn emit_nested_visual_replaced(&mut self, box_id: BoxId, indent_pt: f32) {
        self.emit_nested_visual_replaced_depth(box_id, indent_pt, 0);
    }

    fn emit_nested_visual_replaced_depth(&mut self, box_id: BoxId, indent_pt: f32, depth: usize) {
        if depth >= super::MAX_LAYOUT_DEPTH || self.completed.len() >= MAX_PAGES {
            return;
        }
        for &cid in &self.tree.get(box_id).children {
            let child = self.tree.get(cid);
            match &child.kind {
                BoxKind::Replaced(
                    kind @ (ReplacedKind::Image { .. } | ReplacedKind::Svg { .. }),
                ) => {
                    self.layout_replaced(child, kind, indent_pt);
                }
                BoxKind::Replaced(ReplacedKind::MathMl { .. }) => {}
                k if !k.is_block_level() => {
                    self.emit_nested_visual_replaced_depth(cid, indent_pt, depth + 1);
                }
                _ => {}
            }
        }
    }

    pub(super) fn collect_pre_spans(&mut self, b: &LayoutBox) -> Vec<InlineSpan> {
        let mut spans = Vec::new();
        let mut ctx = InlineStyleCtx::from_style(&b.style);
        ctx.mono = true;
        ctx.in_pre = true;
        for &cid in &b.children {
            self.collect_inline_spans_styled(cid, &mut spans, &ctx);
        }
        // Trim trailing newline characters so `<code>...\n</code>` does not leave a blank bottom row.
        while let Some(last) = spans.last_mut() {
            if last.text.ends_with('\n') {
                last.text.pop();
                if last.text.is_empty() {
                    spans.pop();
                }
            } else {
                break;
            }
        }
        spans
    }

    pub(super) fn layout_pre_block(&mut self, b: &LayoutBox, indent_pt: f32) {
        let spans = self.collect_pre_spans(b);
        if spans.is_empty() || spans.iter().all(|s| s.text.is_empty()) {
            return;
        }
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let code_fs = spans.first().map_or(8.5, |s| s.font_size_pt);
        let pad_top = b
            .style
            .padding
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0);
        let pad_bot = b
            .style
            .padding
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0);
        let pad_left = b
            .style
            .padding
            .inline_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0);
        let pad_right = b
            .style
            .padding
            .inline_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0);
        let has_explicit_pad = pad_top > 0.0 || pad_bot > 0.0 || pad_left > 0.0 || pad_right > 0.0;
        let (pt, pb, pl, pr) = if has_explicit_pad {
            (pad_top, pad_bot, pad_left, pad_right)
        } else {
            (6.0, 6.0, 6.0, 6.0)
        };

        let margin_top = b
            .style
            .margin
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0);
        let margin_bot = b
            .style
            .margin
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0);
        if self.current.has_content && margin_top > 0.0 {
            self.current.cursor_y += margin_top;
        }

        let avail_w = (self.effective_content_w() - indent_pt).max(48.0);
        let (box_x, box_w) =
            resolve_horizontal_box_bounds(&b.style, self.current.content_x() + indent_pt, avail_w);
        let box_left_offset = box_x - self.current.content_x();
        let box_right_offset = (self.current.content_w() - box_left_offset - box_w).max(0.0);
        let max_w = (box_w - pl - pr).max(32.0);
        let lh_mult = resolve_line_height_mult(b.style.line_height.as_deref(), code_fs, 1.35);
        let mut pre_policy = HorizontalTextPolicy::from(&b.style);
        if b.style.white_space == "pre-wrap"
            || b.style.overflow_wrap() != crate::style::OverflowWrap::Normal
        {
            pre_policy.line_break = crate::style::LineBreak::Anywhere;
        }
        let lines = crate::inline::layout_inline_spans_with_policy_session(
            &spans,
            max_w,
            InlineLayoutOptions {
                align: TextAlign::Left,
                align_last: b.style.text_align_last,
                line_height_override: Some(lh_mult),
                first_line_indent_pt: 0.0,
            },
            pre_policy,
            &mut self.shaping.borrow_mut(),
        );
        let box_h: f32 = lines.iter().map(|l| l.line_height_pt).sum::<f32>() + pt + pb;

        if self.current.has_content
            && self.fragment_after_heading != Some(b.id)
            && box_h <= self.current.content_h()
            && box_h > self.current.remaining_h()
        {
            self.advance_column_or_page();
        }

        let fill = b
            .style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or_else(|| PaintColor::rgb(245, 247, 250));
        let stroke_color = b
            .style
            .border_color
            .as_deref()
            .and_then(parse_css_paint_color)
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
        let frame_start_y = self.current.cursor_y;
        self.push_container_frame(
            ContainerChromeSpec {
                fill: Some(fill),
                background_image: b.style.background_image.clone(),
                background_size: b.style.background_size().map(str::to_owned),
                background_position: b.style.background_position().map(str::to_owned),
                background_repeat: b.style.background_repeat().map(str::to_owned),
                box_shadow: b.style.box_shadow().map(str::to_owned),
                stroke: Some((stroke_color, stroke_w)),
                border_style: b.style.border_style,
                accent_bar: None,
                radius_pt: radius,
                radii_pt: if b.style.border_radii_pt.iter().any(|&r| r > 0.0) {
                    b.style.border_radii_pt
                } else {
                    [radius; 4]
                },
                pad_block_start: pt,
                clone_decorations: b.style.box_decoration_break == BoxDecorationBreak::Clone,
            },
            ActiveContainerAxis::Horizontal {
                left_offset_pt: box_left_offset,
                box_width_pt: Some(box_w),
                right_offset_pt: box_right_offset,
                start_y: frame_start_y,
            },
        );
        self.current.cursor_y += pt;
        for line in &lines {
            if line.line_height_pt > self.current.remaining_h() && self.current.has_content {
                self.advance_column_or_page();
            }
            self.emit_shaped_line(
                line,
                self.current.content_x() + box_left_offset + pl,
                &SemanticTag::Code,
            );
        }
        self.current.cursor_y += pb;
        self.pop_container_frame();
        let after_gap = if margin_bot > 0.0 { margin_bot } else { 5.0 };
        self.current.cursor_y += after_gap;
        self.current.mark_col_progress();
    }

    pub(super) fn layout_chrome_container(
        &mut self,
        b: &LayoutBox,
        indent_pt: f32,
        is_quote: bool,
    ) {
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let pad_top = b
            .style
            .padding
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0);
        let pad_bot = b
            .style
            .padding
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0);
        let pad_left = b
            .style
            .padding
            .inline_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0);
        let pad_right = b
            .style
            .padding
            .inline_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let eff_pad_top = if pad_top > 0.0 { pad_top } else { 4.8 };
        let eff_pad_bot = if pad_bot > 0.0 { pad_bot } else { 2.4 };
        let eff_pad_left = if pad_left > 0.0 { pad_left } else { 12.0 };

        let mt = b
            .style
            .margin
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let mb = b
            .style
            .margin
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        if mt > 0.0 && self.current.has_content {
            self.current.cursor_y += mt;
        }

        if self.current.has_content && self.current.remaining_h() < 36.0 {
            self.advance_column_or_page();
        }
        let avail_w = (self.effective_content_w() - indent_pt).max(48.0);
        let (box_x, box_w) =
            resolve_horizontal_box_bounds(&b.style, self.current.content_x() + indent_pt, avail_w);
        let box_left_offset = box_x - self.current.content_x();
        let box_right_offset = (self.current.content_w() - box_left_offset - box_w).max(0.0);
        let inner_indent = box_left_offset + eff_pad_left;

        let callout_defaults = if is_quote {
            None
        } else {
            super::types::default_callout_chrome_colors(&self.doc.dom, b.dom_node)
        };
        let bar_color = b
            .style
            .border_inline_start_color
            .as_deref()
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
        let bar_w = if b.style.border_width.inline_start > 0.0 {
            b.style.border_width.inline_start.clamp(1.0, 8.0)
        } else {
            2.5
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
        let outer_stroke = if b.style.border_width.block_start > 0.0
            && b.style.border_width.block_end > 0.0
            && b.style.border_width.inline_end > 0.0
        {
            let sc = b
                .style
                .border_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(205, 212, 224));
            Some((sc, b.style.border_width.block_start.clamp(0.4, 4.0)))
        } else {
            None
        };

        let draw_start_y = self.current.cursor_y;
        let saved_right = self.right_inset_pt;
        self.right_inset_pt = saved_right.max(box_right_offset + pad_right);
        let is_visible = b.style.visibility() == crate::style::Visibility::Visible;
        if is_visible {
            self.push_container_frame(
                ContainerChromeSpec {
                    fill: Some(bg_fill),
                    background_image: b.style.background_image.clone(),
                    background_size: b.style.background_size().map(str::to_owned),
                    background_position: b.style.background_position().map(str::to_owned),
                    background_repeat: b.style.background_repeat().map(str::to_owned),
                    box_shadow: b.style.box_shadow().map(str::to_owned),
                    stroke: outer_stroke,
                    border_style: b.style.border_style,
                    accent_bar: Some((bar_color, bar_w)),
                    radius_pt: b.style.border_radius_pt,
                    radii_pt: b.style.border_radii_pt,
                    pad_block_start: eff_pad_top,
                    clone_decorations: b.style.box_decoration_break == BoxDecorationBreak::Clone,
                },
                ActiveContainerAxis::Horizontal {
                    left_offset_pt: box_left_offset,
                    box_width_pt: Some(box_w),
                    right_offset_pt: box_right_offset,
                    start_y: draw_start_y,
                },
            );
        }

        self.current.cursor_y += eff_pad_top;
        for &cid in &b.children {
            self.layout_box(cid, inner_indent);
        }
        self.current.cursor_y += eff_pad_bot;
        if is_visible {
            self.pop_container_frame();
        }
        self.right_inset_pt = saved_right;

        self.current.cursor_y += if mb > 0.0 { mb } else { 5.0 };
        self.current.mark_col_progress();
    }

    pub(super) fn layout_styled_block_container(&mut self, b: &LayoutBox, indent_pt: f32) {
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let mt = b
            .style
            .margin
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let mb = b
            .style
            .margin
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let pad_top = b
            .style
            .padding
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let pad_bot = b
            .style
            .padding
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let pad_left = b
            .style
            .padding
            .inline_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let pad_right = b
            .style
            .padding
            .inline_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(0.0)
            .max(0.0);
        let has_accent_bar =
            b.style.border_width.inline_start > b.style.border_width.block_start + 0.5;

        if mt > 0.0 && self.current.has_content {
            self.current.cursor_y += mt;
        }
        self.update_anchor(b);

        let avail_w = (self.effective_content_w() - indent_pt).max(48.0);
        let (box_x, box_w) =
            resolve_horizontal_box_bounds(&b.style, self.current.content_x() + indent_pt, avail_w);
        let box_left_offset = box_x - self.current.content_x();
        let box_right_offset = (self.current.content_w() - box_left_offset - box_w).max(0.0);
        let inner_indent = box_left_offset + pad_left.max(if has_accent_bar { 6.0 } else { 0.0 });

        let fill = b
            .style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color);
        let outer_bw = b
            .style
            .border_width
            .block_start
            .min(b.style.border_width.block_end)
            .min(b.style.border_width.inline_end);
        let stroke = (outer_bw > 0.0).then(|| {
            let sc = b
                .style
                .border_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(200, 208, 220));
            (sc, outer_bw.clamp(0.4, 4.0))
        });
        let accent_bar = has_accent_bar.then(|| {
            let bar_w = b.style.border_width.inline_start.clamp(1.0, 10.0);
            let bar_color = b
                .style
                .border_inline_start_color
                .as_deref()
                .or(b.style.border_color.as_deref())
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(66, 133, 244));
            (bar_color, bar_w)
        });

        let draw_start_y = self.current.cursor_y;
        let opacity = b.style.opacity();
        let item_start_idx = self.current.items.len();
        let start_page_count = self.completed.len();
        let saved_right = self.right_inset_pt;
        self.right_inset_pt = saved_right.max(box_right_offset + pad_right);
        let is_visible = b.style.visibility() == crate::style::Visibility::Visible;
        if is_visible {
            self.push_container_frame(
                ContainerChromeSpec {
                    fill,
                    background_image: b.style.background_image.clone(),
                    background_size: b.style.background_size().map(str::to_owned),
                    background_position: b.style.background_position().map(str::to_owned),
                    background_repeat: b.style.background_repeat().map(str::to_owned),
                    box_shadow: b.style.box_shadow().map(str::to_owned),
                    stroke,
                    border_style: b.style.border_style,
                    accent_bar,
                    radius_pt: b.style.border_radius_pt,
                    radii_pt: b.style.border_radii_pt,
                    pad_block_start: pad_top,
                    clone_decorations: b.style.box_decoration_break == BoxDecorationBreak::Clone,
                },
                ActiveContainerAxis::Horizontal {
                    left_offset_pt: box_left_offset,
                    box_width_pt: Some(box_w),
                    right_offset_pt: box_right_offset,
                    start_y: draw_start_y,
                },
            );
        }

        self.current.cursor_y += pad_top;
        for &cid in &b.children {
            self.layout_box(cid, inner_indent);
        }
        self.current.cursor_y += pad_bot;
        let content_h = self.current.content_h();
        let explicit_or_min_h = b
            .style
            .block_size
            .to_pt(fs, 12.0, Some(content_h))
            .or_else(|| {
                b.style
                    .min_block_size
                    .and_then(|m| m.to_pt(fs, 12.0, Some(content_h)))
            });
        if let Some(target_h) = explicit_or_min_h.filter(|h| h.is_finite() && *h > 0.0) {
            let target_y = draw_start_y + target_h.clamp(1.0, content_h);
            if self.current.cursor_y < target_y {
                self.current.cursor_y = target_y;
                self.current.has_content = true;
            }
        } else if let Some(ar) = b.style.aspect_ratio()
            && b.style.block_size == crate::css::values::LengthPercentage::Auto
        {
            let min_h = (box_w / ar).clamp(1.0, content_h);
            let target_y = draw_start_y + min_h;
            if self.current.cursor_y < target_y {
                self.current.cursor_y = target_y;
                self.current.has_content = true;
            }
        }
        let pre_pop_len = self.current.items.len();
        if is_visible {
            self.pop_container_frame();
        }
        let chrome_inserted = self.current.items.len().saturating_sub(pre_pop_len);
        if self.completed.len() == start_page_count && item_start_idx < self.current.items.len() {
            let box_h = (self.current.cursor_y - draw_start_y).max(1.0);
            let box_rect = RectPt {
                x: box_x,
                y: draw_start_y,
                w: box_w,
                h: box_h,
            };
            let clip_radius = b
                .style
                .border_radii_pt
                .into_iter()
                .fold(b.style.border_radius_pt, f32::max);
            if opacity < 0.999 {
                super::types::apply_opacity_to_draw_items(
                    &mut self.current.items[item_start_idx..],
                    opacity,
                );
            }
            if b.style.overflow() != crate::style::Overflow::Visible {
                let child_start = (item_start_idx + chrome_inserted).min(self.current.items.len());
                if child_start < self.current.items.len() {
                    self.current.items.insert(
                        child_start,
                        TaggedDrawItem {
                            tag: SemanticTag::Artifact,
                            item: DrawItem::ClipPush {
                                rect: box_rect,
                                radius_pt: clip_radius,
                            },
                        },
                    );
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::ClipPop,
                    });
                }
            }
            if let Some(cp_raw) = b.style.clip_path()
                && let Some((commands, even_odd)) =
                    super::types::parse_css_clip_path(cp_raw, box_rect, fs)
            {
                self.current.items.insert(
                    item_start_idx,
                    TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::ClipPathPush { commands, even_odd },
                    },
                );
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPop,
                });
            }
            if let Some(tf_raw) = b.style.transform()
                && let Some(matrix) = super::types::parse_css_transform_matrix(
                    tf_raw,
                    b.style.transform_origin(),
                    box_rect,
                    fs,
                )
            {
                self.current.items.insert(
                    item_start_idx,
                    TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::TransformPush { matrix },
                    },
                );
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::TransformPop,
                });
            }
            let blend_mode = b.style.mix_blend_mode();
            if blend_mode != crate::style::BlendMode::Normal {
                self.current.items.insert(
                    item_start_idx,
                    TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::BlendModePush { mode: blend_mode },
                    },
                );
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::BlendModePop,
                });
            }
        }
        self.right_inset_pt = saved_right;

        self.current.cursor_y += if mb > 0.0 { mb } else { 4.0 };
        self.current.mark_col_progress();
    }

    pub(super) fn layout_list_item(
        &mut self,
        b: &LayoutBox,
        ordered: bool,
        index: usize,
        indent_pt: f32,
    ) {
        let counter_depth = self.enter_box_counters(b);
        let suppress_marker = b.style.list_style_none
            || b.style
                .list_style_type
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("none"));
        let is_inside = b.style.list_style_position() == crate::style::ListStylePosition::Inside;
        let bullet_text = if suppress_marker {
            None
        } else {
            let b_str = if let Some(ref lst) = b.style.list_style_type {
                self.counter_styles.format_marker(index as i32, Some(lst))
            } else if ordered {
                format!("{index}. ")
            } else {
                "•".to_owned()
            };
            Some(b_str)
        };
        let marker_paint = b
            .style
            .color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or(PaintColor::Rgba(ColorRgba::BLACK));
        let (marker_w, marker_lines) = if is_inside || bullet_text.is_none() {
            (0.0_f32, Vec::new())
        } else {
            let marker_span = InlineSpan::plain_paint(
                bullet_text.clone().unwrap_or_default(),
                b.style.font_size_pt.clamp(8.0, 14.0),
                false,
                false,
                marker_paint.clone(),
            );
            let lines = layout_inline_spans(
                &[marker_span],
                120.0,
                TextAlign::Left,
                Some(1.45),
                self.fonts,
            );
            let measured_w = lines.first().map(|l| l.inline_size_pt).unwrap_or(0.0);
            let width = (measured_w + 6.0).clamp(16.0, 120.0);
            (width, lines)
        };
        let mut spans = Vec::new();
        if is_inside && let Some(mut b_str) = bullet_text {
            if !b_str.ends_with(' ') {
                b_str.push(' ');
            }
            spans.push(InlineSpan::plain_paint(
                b_str,
                b.style.font_size_pt.clamp(8.0, 14.0),
                false,
                false,
                marker_paint,
            ));
        }
        let mut nested_blocks = Vec::new();
        for &cid in &b.children {
            let child = self.tree.get(cid);
            if matches!(child.tag.as_deref(), Some("ul" | "ol")) {
                nested_blocks.push(cid);
            } else {
                self.collect_inline_spans(cid, &mut spans, false, false, None, false);
            }
        }
        let body_indent = if is_inside {
            indent_pt
        } else {
            indent_pt + marker_w
        };
        let nested_indent = if suppress_marker || is_inside {
            indent_pt + 14.0
        } else {
            body_indent
        };
        let max_w = (self.effective_content_w() - body_indent).max(48.0);
        let body_lines =
            layout_inline_spans(&spans, max_w, TextAlign::Left, Some(1.45), self.fonts);

        if let Some(first_body) = body_lines.first()
            && first_body.line_height_pt > self.current.remaining_h()
            && self.current.has_content
        {
            self.advance_column_or_page();
        }

        let start_y = self.current.cursor_y;
        if let Some(ml) = marker_lines.first() {
            let saved_y = self.current.cursor_y;
            self.current.cursor_y = start_y;
            self.emit_shaped_line(
                ml,
                self.current.content_x() + indent_pt + 2.0,
                &SemanticTag::ListLabel,
            );
            self.current.cursor_y = saved_y;
        }
        self.emit_lines_paginated(
            &body_lines,
            body_indent,
            &SemanticTag::ListBody,
            1,
            1,
            BreakInside::Auto,
        );
        self.current.cursor_y += 2.0;
        self.current.mark_col_progress();
        for nested in nested_blocks {
            self.layout_box(nested, nested_indent);
        }
        self.leave_box_counters(counter_depth);
    }

    pub(super) fn layout_hr(&mut self, b: &LayoutBox, indent_pt: f32) {
        if b.dom_node.is_some_and(|nid| {
            self.doc.dom.has_class(nid, "sorane-pagebreak")
                || self.doc.dom.has_class(nid, "sorane-columnbreak")
        }) {
            return;
        }
        if self.current.remaining_h() < 12.0 && self.current.has_content {
            self.advance_column_or_page();
        }
        let y = self.current.cursor_y + 5.0;
        let x = self.current.content_x() + indent_pt;
        let hr_color = b
            .style
            .border_color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or_else(|| PaintColor::rgb(200, 200, 200));
        let hr_w = b
            .style
            .border_width
            .block_start
            .max(b.style.border_width.block_end);
        let width_pt = if hr_w > 0.0 { hr_w } else { 0.75 };
        if b.style.visibility() == crate::style::Visibility::Visible {
            let mut line_items = Vec::new();
            push_styled_line(
                &mut line_items,
                x,
                y,
                x + (self.effective_content_w() - indent_pt).max(32.0),
                y,
                &hr_color,
                width_pt,
                b.style.border_style,
            );
            for item in line_items {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item,
                });
            }
        }
        self.current.cursor_y += 10.0;
        self.current.mark_col_progress();
    }

    pub(super) fn emit_line_at(
        &mut self,
        line: &ShapedLine,
        x_origin: f32,
        top_y: f32,
        tag: &SemanticTag,
    ) {
        let baseline_y = top_y + line.ascent_pt;
        for run in &line.runs {
            push_decorated_run(&mut self.current.items, run, x_origin, baseline_y, tag);
        }
        self.current.has_content = true;
    }

    fn resolve_horizontal_grid_unit(&self) -> f32 {
        if let Some(p) = self.baseline_grid_pt.filter(|p| *p >= 4.0) {
            return p;
        }
        let root = self.doc.box_tree.get(self.doc.box_tree.root);
        let style = root
            .children
            .iter()
            .map(|&id| self.doc.box_tree.get(id))
            .find(|b| b.tag.as_deref() == Some("body"))
            .map_or(&root.style, |b| &b.style);
        let fs = style.font_size_pt.clamp(6.0, 48.0);
        let lh = resolve_line_height_mult(style.line_height.as_deref(), fs, 1.5);
        (fs * lh).max(12.0)
    }

    /// Detect a leading left-floated plain-text inline/inline-block child (such as
    /// `<span class="sorane-dropcap">本</span>`) so paragraphs can wrap around it.
    fn find_leading_dropcap_child(
        &self,
        b: &LayoutBox,
    ) -> Option<(crate::box_tree::BoxId, String, crate::style::ComputedStyle)> {
        fn has_complex_descendant(
            tree: &crate::box_tree::LogicalBoxTree,
            id: crate::box_tree::BoxId,
        ) -> bool {
            let bx = tree.get(id);
            if bx.kind.is_block_level()
                || matches!(
                    bx.kind,
                    BoxKind::Replaced(_) | BoxKind::Footnote | BoxKind::Sidenote | BoxKind::Ruby
                )
            {
                return true;
            }
            bx.children
                .iter()
                .any(|&cid| has_complex_descendant(tree, cid))
        }

        for &cid in &b.children {
            let child = self.tree.get(cid);
            if let BoxKind::Text(t) = &child.kind {
                if t.chars().all(char::is_whitespace) {
                    continue;
                }
                return None;
            }
            if matches!(child.kind, BoxKind::Inline | BoxKind::InlineBlock)
                && matches!(
                    child.style.float,
                    crate::style::FloatValue::Left | crate::style::FloatValue::InlineStart
                )
                && !has_complex_descendant(self.tree, cid)
            {
                let text = collect_plain_text(self.tree, cid);
                if !text.trim().is_empty() {
                    return Some((cid, text, child.style.clone()));
                }
            }
            return None;
        }
        None
    }

    fn build_dropcap_span(
        &self,
        fl_text: String,
        fl_style: &crate::style::ComputedStyle,
        fl_fs: f32,
        fallback_mono: bool,
        fl_paint: PaintColor,
        fallback_family: Option<&str>,
    ) -> InlineSpan {
        let fl_bold = fl_style.font_weight >= 600;
        let fl_italic = matches!(fl_style.font_style.as_str(), "italic" | "oblique");
        let mut fl_span = InlineSpan::plain_paint(fl_text, fl_fs, fl_bold, fallback_mono, fl_paint);
        fl_span.font_weight = fl_style.font_weight;
        fl_span.italic = fl_italic;
        fl_span.font_family = fl_style
            .font_family
            .clone()
            .or_else(|| fallback_family.map(str::to_owned));
        fl_span.font_features = fl_style.resolved_font_features();
        fl_span.font_variations = fl_style.font_variation_settings.clone();
        fl_span.letter_spacing_pt = fl_style.letter_spacing_pt;
        fl_span.inline_bg = fl_style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color);
        fl_span.overprint = fl_style.overprint();
        fl_span.processing_step = fl_style.processing_step();
        fl_span
    }

    #[allow(clippy::too_many_arguments)]
    fn place_dropcap_span(
        &mut self,
        fl_span: &InlineSpan,
        fl_style: &crate::style::ComputedStyle,
        fl_fs: f32,
        max_w: f32,
        eff_indent: f32,
        mt: &mut f32,
        tag: &SemanticTag,
    ) {
        let cap_lines = crate::inline::layout_inline_spans_with_policy_session(
            std::slice::from_ref(fl_span),
            max_w,
            InlineLayoutOptions {
                align: TextAlign::Left,
                align_last: crate::style::TextAlignLast::Auto,
                line_height_override: Some(1.0),
                first_line_indent_pt: 0.0,
            },
            HorizontalTextPolicy::from(fl_style),
            &mut self.shaping.borrow_mut(),
        );
        if let Some(cap_line) = cap_lines.first() {
            let pad_t = fl_style
                .padding
                .block_start
                .to_pt(fl_fs, 12.0, None)
                .unwrap_or(0.0)
                .max(0.0);
            let pad_b = fl_style
                .padding
                .block_end
                .to_pt(fl_fs, 12.0, None)
                .unwrap_or(0.0)
                .max(0.0);
            let pad_l = fl_style
                .padding
                .inline_start
                .to_pt(fl_fs, 12.0, None)
                .unwrap_or(0.0)
                .max(0.0);
            let pad_r = fl_style
                .padding
                .inline_end
                .to_pt(fl_fs, 12.0, None)
                .unwrap_or(0.0)
                .max(0.0);
            let mr = fl_style
                .margin
                .inline_end
                .to_pt(fl_fs, 12.0, None)
                .unwrap_or(4.0)
                .max(0.0);
            let mb_cap = fl_style
                .margin
                .block_end
                .to_pt(fl_fs, 12.0, None)
                .unwrap_or(2.0)
                .max(0.0);
            let cap_w = cap_line.inline_size_pt + pad_l + pad_r;
            let cap_h =
                (cap_line.ascent_pt + cap_line.descent_pt).max(fl_fs * 0.95) + pad_t + pad_b;
            if *mt > 0.0 && self.current.has_content {
                self.current.cursor_y += *mt;
            }
            *mt = 0.0;
            if cap_h > self.current.remaining_h() && self.current.has_content {
                self.advance_column_or_page();
            }
            let cap_x = self.current.content_x() + eff_indent;
            let cap_y = self.current.cursor_y;
            if let Some(ref bg) = fl_span.inline_bg {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: make_rect_item(
                        RectPt {
                            x: cap_x,
                            y: cap_y,
                            w: cap_w,
                            h: cap_h,
                        },
                        fl_style.border_radius_pt,
                        Some(bg.clone()),
                        None,
                    ),
                });
            }
            let mut cap_no_bg = cap_line.clone();
            for r in &mut cap_no_bg.runs {
                r.inline_bg = None;
            }
            let cap_baseline_y = cap_y + pad_t + cap_line.ascent_pt;
            for run in &cap_no_bg.runs {
                push_decorated_run(
                    &mut self.current.items,
                    run,
                    cap_x + pad_l,
                    cap_baseline_y,
                    tag,
                );
            }
            self.current.has_content = true;
            self.current
                .inline_floats
                .push(super::types::ActiveInlineFloat {
                    top_y: cap_y,
                    bottom_y: cap_y + cap_h + mb_cap,
                    width_pt: cap_w + mr,
                    is_right: false,
                });
        }
    }
}

fn shift_jidori_lines(lines: &mut [ShapedLine], max_w: f32, target_w: f32, align: TextAlign) {
    let shift = match align {
        TextAlign::Center => ((max_w - target_w) * 0.5).max(0.0),
        TextAlign::Right => (max_w - target_w).max(0.0),
        _ => 0.0,
    };
    if shift > 0.01 {
        for line in lines {
            for run in &mut line.runs {
                run.inline_offset_pt += shift;
            }
        }
    }
}

fn is_first_letter_opening_punct(ch: char) -> bool {
    matches!(
        ch,
        '(' | '[' | '{' | '"' | '\'' | '\u{201C}' | '\u{2018}' | '「' | '『' | '（' | '《' | '«'
    )
}

fn find_first_letter_span(spans: &[InlineSpan]) -> Option<(usize, usize, usize)> {
    for (idx, sp) in spans.iter().enumerate() {
        if sp.inline_math.is_some() || sp.inline_ruby.is_some() || sp.leader_pattern.is_some() {
            continue;
        }
        let mut iter = sp.text.char_indices().peekable();
        while let Some(&(_, c)) = iter.peek() {
            if c.is_whitespace() {
                iter.next();
            } else {
                break;
            }
        }
        let &(start_b, first_c) = iter.peek()?;
        let mut end_b = start_b + first_c.len_utf8();
        iter.next();
        if is_first_letter_opening_punct(first_c) {
            while let Some(&(pos, c)) = iter.peek() {
                end_b = pos + c.len_utf8();
                iter.next();
                if !is_first_letter_opening_punct(c) {
                    break;
                }
            }
        }
        return Some((idx, start_b, end_b));
    }
    None
}

fn apply_first_line_style(
    line: &mut ShapedLine,
    fline: &crate::style::ComputedStyle,
    session: &mut crate::font::ShapingSession<'_>,
) {
    let fonts = session.bundle();
    let fl_paint = fline.color.as_deref().and_then(parse_css_paint_color);
    let fl_tf = fline.text_transform();
    let fl_features = fline.resolved_font_features();
    let fl_bold = fline.font_weight >= 600;
    let fl_italic = matches!(fline.font_style.as_str(), "italic" | "oblique");
    let fl_fs = fline.font_size_pt.clamp(6.0, 96.0);
    let fl_ls = fline.letter_spacing_pt;

    let mut cursor_x = line.runs.first().map_or(0.0, |r| r.inline_offset_pt);
    for run in &mut line.runs {
        if run.inline_math.is_some() || run.inline_ruby.is_some() || run.text.is_empty() {
            run.inline_offset_pt = cursor_x;
            cursor_x += run.advance_pt;
            continue;
        }
        if let Some(ref p) = fl_paint {
            run.paint = Some(p.clone());
            run.color = p.to_rgba_fallback();
        }
        let next_text = if fl_tf != crate::style::TextTransform::None {
            crate::style::apply_text_transform(&run.text, fl_tf)
        } else {
            run.text.clone()
        };
        let first_ch = next_text
            .chars()
            .find(|c| !c.is_whitespace())
            .unwrap_or('A');
        let next_font = fonts
            .select_font_for_char_family(
                first_ch,
                fline.font_family.as_deref(),
                fl_bold,
                fl_italic,
                false,
            )
            .unwrap_or(run.font_id);
        let next_features = if !fl_features.is_empty() {
            fl_features.clone()
        } else {
            run.font_features.clone()
        };
        let next_ls = if fl_ls.abs() > 0.001 {
            fl_ls
        } else {
            run.letter_spacing_pt
        };
        let needs_reshape = next_text != run.text
            || next_font != run.font_id
            || (fl_fs - run.font_size_pt).abs() > 0.05
            || next_features != run.font_features
            || (next_ls - run.letter_spacing_pt).abs() > 0.001;
        run.inline_offset_pt = cursor_x;
        if needs_reshape {
            run.text = next_text;
            run.font_id = next_font;
            run.font_size_pt = fl_fs;
            run.font_features = next_features;
            run.letter_spacing_pt = next_ls;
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
            if next_ls.abs() > 0.001 {
                let mut adv = shaped.advance_pt;
                for g in &mut shaped.glyphs {
                    let n = (g.x_advance_pt + next_ls).max(0.0);
                    adv += n - g.x_advance_pt;
                    g.x_advance_pt = n;
                }
                shaped.advance_pt = adv.max(0.0);
            }
            run.advance_pt = shaped.advance_pt;
            run.glyphs = shaped.glyphs;
        }
        cursor_x += run.advance_pt;
    }
    line.inline_size_pt = cursor_x;
}
