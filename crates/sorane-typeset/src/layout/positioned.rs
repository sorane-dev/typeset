// SPDX-License-Identifier: MIT OR Apache-2.0

//! Inline floats (`float: left | right`), page floats, and `position: absolute` layout.

use super::*;

impl<'a> Paginator<'a> {
    /// Place a `float: left | right` box into an offscreen sub-layout, position it at the
    /// column edge starting at `cursor_y`, and record its exclusion zone for text wraparound.
    pub(super) fn place_inline_float(&mut self, b: &LayoutBox, indent_pt: f32, is_right: bool) {
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let col_w = (self.effective_content_w() - indent_pt).max(72.0);
        let default_w = (col_w * 0.40).clamp(64.0, (col_w * 0.65).max(64.0));
        let explicit_w = b
            .style
            .inline_size
            .to_pt(fs, 12.0, Some(col_w))
            .or_else(|| {
                b.style
                    .max_inline_size
                    .and_then(|m| m.to_pt(fs, 12.0, Some(col_w)))
            });
        let float_w = explicit_w
            .unwrap_or(default_w)
            .clamp(36.0, (col_w - 36.0).max(36.0));

        let saved_items = std::mem::take(&mut self.current.items);
        let saved_has_content = self.current.has_content;
        let fill = b
            .style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color);
        let stroke = if b.style.border_width.block_start > 0.0 {
            let sc = b
                .style
                .border_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(180, 188, 200));
            Some((sc, b.style.border_width.block_start.clamp(0.5, 4.0)))
        } else {
            None
        };
        let pad_top = b
            .style
            .padding
            .block_start
            .to_pt(fs, 12.0, None)
            .unwrap_or(if fill.is_some() || stroke.is_some() {
                6.0
            } else {
                0.0
            })
            .max(0.0);
        let pad_bot = b
            .style
            .padding
            .block_end
            .to_pt(fs, 12.0, None)
            .unwrap_or(pad_top)
            .max(0.0);
        let pad_h = b
            .style
            .padding
            .inline_start
            .to_pt(fs, 12.0, Some(float_w))
            .unwrap_or(if fill.is_some() || stroke.is_some() {
                6.0
            } else {
                0.0
            })
            .max(0.0);

        let mut cur_y = pad_top;
        self.render_subtree_in_column(
            b.id,
            pad_h,
            (float_w - pad_h * 2.0).max(24.0),
            None,
            &mut cur_y,
        );
        let mut items = std::mem::replace(&mut self.current.items, saved_items);
        self.current.has_content = saved_has_content;
        let mut float_w = float_w;
        if explicit_w.is_none() {
            let mut max_x = 0.0_f32;
            for ti in &items {
                let x_end = match &ti.item {
                    DrawItem::TextRun { x, advance_pt, .. } => *x + *advance_pt,
                    DrawItem::Rect { rect, .. }
                    | DrawItem::RoundedRect { rect, .. }
                    | DrawItem::Svg { rect, .. }
                    | DrawItem::RasterImage { rect, .. } => rect.x + rect.w,
                    DrawItem::Line { x1, x2, .. } => x1.max(*x2),
                    _ => 0.0,
                };
                if x_end > max_x {
                    max_x = x_end;
                }
            }
            let content_w = max_x + pad_h;
            if max_x > 0.0 && content_w + 1.0 < float_w && content_w < default_w - 8.0 {
                float_w = content_w.clamp(fs.max(10.0), float_w);
            }
        }
        let height_pt = (cur_y + pad_bot).max(12.0);
        if fill.is_some() || b.style.background_image.is_some() || stroke.is_some() {
            let radii = if b.style.border_radii_pt.iter().any(|&r| r > 0.0) {
                b.style.border_radii_pt
            } else {
                [b.style.border_radius_pt; 4]
            };
            let chrome = make_box_chrome_items(
                RectPt {
                    x: 0.0,
                    y: 0.0,
                    w: float_w,
                    h: height_pt,
                },
                radii,
                fill,
                b.style.background_image.as_deref(),
                stroke,
                b.style.border_style,
            );
            for (off, item) in chrome.into_iter().enumerate() {
                items.insert(
                    off,
                    TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item,
                    },
                );
            }
        }

        if height_pt > self.current.remaining_h() && self.current.has_content {
            self.advance_column_or_page();
        }
        let top_y = self.current.cursor_y;
        let float_x = if is_right {
            self.current.content_x() + self.effective_content_w() - float_w
        } else {
            self.current.content_x() + indent_pt
        };
        shift_draw_items_xy(&mut items, float_x, top_y);
        self.current.items.extend(items);
        self.current.inline_floats.push(ActiveInlineFloat {
            is_right,
            width_pt: float_w + 10.0,
            top_y,
            bottom_y: top_y + height_pt + 6.0,
        });
        self.current.has_content = true;
    }

    /// Place a `position: absolute | fixed` box out of normal flow relative to the current
    /// page content area using `top`/`right`/`bottom`/`left` offsets.
    pub(super) fn layout_positioned_absolute(&mut self, b: &LayoutBox) {
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let (cb_x, cb_y, cb_w, cb_h) = if b.style.position == PositionValue::Fixed {
            (
                0.0,
                0.0,
                self.current.master.size.width_pt,
                self.current.master.size.height_pt,
            )
        } else {
            (
                self.current.page_content_x(),
                self.current.content_y(),
                self.current.page_content_w(),
                self.current.content_h(),
            )
        };

        let left_inset = b
            .style
            .inset_left
            .and_then(|v| v.to_pt(fs, 12.0, Some(cb_w)));
        let right_inset = b
            .style
            .inset_right
            .and_then(|v| v.to_pt(fs, 12.0, Some(cb_w)));
        let top_inset = b
            .style
            .inset_top
            .and_then(|v| v.to_pt(fs, 12.0, Some(cb_h)));
        let bottom_inset = b
            .style
            .inset_bottom
            .and_then(|v| v.to_pt(fs, 12.0, Some(cb_h)));

        let box_w = b
            .style
            .inline_size
            .to_pt(fs, 12.0, Some(cb_w))
            .or_else(|| match (left_inset, right_inset) {
                (Some(l), Some(r)) => Some((cb_w - l - r).max(16.0)),
                _ => None,
            })
            .or_else(|| {
                b.style
                    .max_inline_size
                    .and_then(|m| m.to_pt(fs, 12.0, Some(cb_w)))
            })
            .unwrap_or_else(|| {
                let max_w = cb_w.max(0.0);
                (max_w * 0.45).clamp(48.0_f32.min(max_w), max_w)
            })
            .clamp(16.0_f32.min(cb_w.max(0.0)), cb_w.max(0.0));

        let inset_h = match (top_inset, bottom_inset) {
            (Some(t), Some(bt)) => Some((cb_h - t - bt).max(12.0)),
            _ => None,
        };
        let explicit_h = b.style.block_size.to_pt(fs, 12.0, Some(cb_h)).or(inset_h);
        let min_h = b
            .style
            .min_block_size
            .and_then(|m| m.to_pt(fs, 12.0, Some(cb_h)));

        let saved_items = std::mem::take(&mut self.current.items);
        let saved_has_content = self.current.has_content;
        let fill = b
            .style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color);
        let stroke = if b.style.border_width.block_start > 0.0 {
            let sc = b
                .style
                .border_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(180, 188, 200));
            Some((sc, b.style.border_width.block_start.clamp(0.5, 4.0)))
        } else {
            None
        };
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
            .unwrap_or(pad_top)
            .max(0.0);
        let pad_h = b
            .style
            .padding
            .inline_start
            .to_pt(fs, 12.0, Some(box_w))
            .unwrap_or(0.0)
            .max(0.0);

        let inner_avail_h = explicit_h
            .or(min_h)
            .map(|h| (h - pad_top - pad_bot).max(12.0));
        let mut cur_y = pad_top;
        self.render_subtree_in_column(
            b.id,
            pad_h,
            (box_w - pad_h * 2.0).max(16.0),
            inner_avail_h,
            &mut cur_y,
        );
        let mut items = std::mem::replace(&mut self.current.items, saved_items);
        self.current.has_content = saved_has_content;

        let mut box_h = explicit_h.unwrap_or(cur_y + pad_bot).max(12.0);
        if let Some(mh) = min_h {
            box_h = box_h.max(mh);
        }
        let radii = if b.style.border_radii_pt.iter().any(|&r| r > 0.0) {
            b.style.border_radii_pt
        } else {
            [b.style.border_radius_pt; 4]
        };
        let uniform_r = radii.into_iter().fold(0.0_f32, f32::max);
        let box_local_rect = RectPt {
            x: 0.0,
            y: 0.0,
            w: box_w,
            h: box_h,
        };
        let mut chrome_count = 0usize;
        if fill.is_some()
            || b.style.background_image.is_some()
            || stroke.is_some()
            || b.style.box_shadow().is_some()
        {
            let mut chrome = Vec::new();
            emit_box_drop_shadows(
                &mut chrome,
                box_local_rect,
                uniform_r,
                b.style.box_shadow(),
                fs,
            );
            chrome.extend(make_box_chrome_items_with_bg(
                box_local_rect,
                radii,
                fill,
                b.style
                    .background_image
                    .as_deref()
                    .map(|image| BgImageSpec {
                        image,
                        size: b.style.background_size(),
                        position: b.style.background_position(),
                        repeat: b.style.background_repeat(),
                    }),
                stroke,
                b.style.border_style,
            ));
            emit_box_inset_shadows(
                &mut chrome,
                box_local_rect,
                uniform_r,
                b.style.box_shadow(),
                fs,
            );
            chrome_count = chrome.len();
            for (off, item) in chrome.into_iter().enumerate() {
                items.insert(
                    off,
                    TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item,
                    },
                );
            }
        }
        if b.style.overflow() != crate::style::Overflow::Visible && chrome_count < items.len() {
            items.insert(
                chrome_count,
                TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPush {
                        rect: box_local_rect,
                        radius_pt: uniform_r,
                    },
                },
            );
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::ClipPop,
            });
        }

        let abs_x = if let Some(l) = left_inset {
            cb_x + l
        } else if let Some(r) = right_inset {
            cb_x + cb_w - r - box_w
        } else {
            self.current.content_x()
        };
        let abs_y = if let Some(t) = top_inset {
            cb_y + t
        } else if let Some(bt) = bottom_inset {
            cb_y + cb_h - bt - box_h
        } else {
            self.current.cursor_y
        };
        let abs_rect = RectPt {
            x: abs_x,
            y: abs_y,
            w: box_w,
            h: box_h,
        };
        apply_opacity_to_draw_items(&mut items, b.style.opacity());
        shift_draw_items_xy(&mut items, abs_x, abs_y);
        if let Some(cp_raw) = b.style.clip_path()
            && let Some((commands, even_odd)) = types::parse_css_clip_path(cp_raw, abs_rect, fs)
            && !items.is_empty()
        {
            items.insert(
                0,
                TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPathPush { commands, even_odd },
                },
            );
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::ClipPop,
            });
        }
        if let Some(tf_raw) = b.style.transform()
            && let Some(matrix) =
                parse_css_transform_matrix(tf_raw, b.style.transform_origin(), abs_rect, fs)
            && !items.is_empty()
        {
            items.insert(
                0,
                TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::TransformPush { matrix },
                },
            );
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::TransformPop,
            });
        }
        let blend_mode = b.style.mix_blend_mode();
        if blend_mode != crate::style::BlendMode::Normal && !items.is_empty() {
            items.insert(
                0,
                TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::BlendModePush { mode: blend_mode },
                },
            );
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::BlendModePop,
            });
        }
        if b.style.z_index().is_some_and(|z| z < 0) {
            items.extend(std::mem::take(&mut self.current.items));
            self.current.items = items;
        } else {
            self.current.items.extend(items);
        }
        self.current.has_content = true;
    }

    pub(super) fn prepare_page_float(&mut self, b: &LayoutBox) -> PreparedPageFloat {
        let saved_items = std::mem::take(&mut self.current.items);
        let saved_has_content = self.current.has_content;
        let x = self.current.page_content_x();
        let max_w = self.current.page_content_w();
        let fill = b
            .style
            .background_color
            .as_deref()
            .and_then(parse_css_paint_color);
        let stroke = if b.style.border_width.block_start > 0.0 {
            let sc = b
                .style
                .border_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(180, 188, 200));
            Some((sc, b.style.border_width.block_start.clamp(0.5, 3.0)))
        } else {
            None
        };
        let pad = if fill.is_some() || stroke.is_some() {
            6.0_f32
        } else {
            0.0_f32
        };
        let mut cur_y = pad;
        self.render_subtree_in_column(
            b.id,
            x + pad,
            (max_w - pad * 2.0).max(24.0),
            None,
            &mut cur_y,
        );
        let mut items = std::mem::replace(&mut self.current.items, saved_items);
        self.current.has_content = saved_has_content;
        let height_pt = (cur_y + pad).max(12.0);
        if fill.is_some() || stroke.is_some() {
            items.insert(
                0,
                TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Rect {
                        rect: RectPt {
                            x,
                            y: 0.0,
                            w: max_w,
                            h: height_pt,
                        },
                        fill,
                        stroke,
                    },
                },
            );
        }
        PreparedPageFloat { height_pt, items }
    }
}
