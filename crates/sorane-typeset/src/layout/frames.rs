// SPDX-License-Identifier: MIT OR Apache-2.0

//! Container chrome frames (`box-decoration-break: slice | clone`) across page/column breaks.

use super::*;

impl<'a> Paginator<'a> {
    pub(super) fn push_container_frame(
        &mut self,
        spec: ContainerChromeSpec,
        axis: ActiveContainerAxis,
    ) {
        self.active_frames.push(ActiveContainerFrame {
            spec,
            axis,
            bg_insert_idx: self.current.items.len(),
            is_first_fragment: true,
        });
    }

    fn emit_container_frame_fragment(
        &mut self,
        frame: &ActiveContainerFrame,
        is_last_fragment: bool,
    ) {
        match &frame.axis {
            ActiveContainerAxis::Horizontal {
                left_offset_pt,
                box_width_pt,
                right_offset_pt,
                start_y,
            } => {
                let raw_h = self.current.cursor_y - *start_y;
                if !is_last_fragment && raw_h <= 0.5 {
                    return;
                }
                if is_last_fragment && !frame.is_first_fragment && raw_h <= 0.5 {
                    return;
                }
                let h = if frame.is_first_fragment && is_last_fragment {
                    raw_h.max(12.0)
                } else {
                    raw_h.max(4.0)
                };
                let x = self.current.content_x() + *left_offset_pt;
                let w = box_width_pt.unwrap_or_else(|| {
                    (self.current.content_w() - *left_offset_pt - *right_offset_pt).max(32.0)
                });
                let radii = if (frame.is_first_fragment && is_last_fragment)
                    || frame.spec.clone_decorations
                {
                    if frame.spec.radii_pt.iter().any(|&r| r > 0.0) {
                        frame.spec.radii_pt
                    } else {
                        [frame.spec.radius_pt; 4]
                    }
                } else {
                    [0.0; 4]
                };
                if frame.spec.fill.is_some()
                    || frame.spec.background_image.is_some()
                    || frame.spec.stroke.is_some()
                    || frame.spec.box_shadow.is_some()
                {
                    let idx = frame.bg_insert_idx.min(self.current.items.len());
                    let frame_rect = RectPt {
                        x,
                        y: *start_y,
                        w,
                        h,
                    };
                    let uniform_r = radii.into_iter().fold(0.0_f32, f32::max);
                    let mut chrome_items = Vec::new();
                    emit_box_drop_shadows(
                        &mut chrome_items,
                        frame_rect,
                        uniform_r,
                        frame.spec.box_shadow.as_deref(),
                        12.0,
                    );
                    chrome_items.extend(make_box_chrome_items_with_bg(
                        frame_rect,
                        radii,
                        frame.spec.fill.clone(),
                        frame
                            .spec
                            .background_image
                            .as_deref()
                            .map(|image| BgImageSpec {
                                image,
                                size: frame.spec.background_size.as_deref(),
                                position: frame.spec.background_position.as_deref(),
                                repeat: frame.spec.background_repeat.as_deref(),
                            }),
                        frame.spec.stroke.clone(),
                        frame.spec.border_style,
                    ));
                    emit_box_inset_shadows(
                        &mut chrome_items,
                        frame_rect,
                        uniform_r,
                        frame.spec.box_shadow.as_deref(),
                        12.0,
                    );
                    for (off, item) in chrome_items.into_iter().enumerate() {
                        self.current.items.insert(
                            idx + off,
                            TaggedDrawItem {
                                tag: SemanticTag::Artifact,
                                item,
                            },
                        );
                    }
                }
                if let Some((ref bar_color, bar_w)) = frame.spec.accent_bar {
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::Line {
                            x1: x + bar_w * 0.5,
                            y1: *start_y,
                            x2: x + bar_w * 0.5,
                            y2: *start_y + h,
                            color: bar_color.clone(),
                            width_pt: bar_w,
                        },
                    });
                }
            }
            ActiveContainerAxis::Vertical {
                start_x,
                top_indent_pt,
            } => {
                let raw_w = if self.current.vertical_lr {
                    self.current.cursor_x - *start_x
                } else {
                    *start_x - self.current.cursor_x
                };
                if !is_last_fragment && raw_w <= 0.5 {
                    return;
                }
                if is_last_fragment && !frame.is_first_fragment && raw_w <= 0.5 {
                    return;
                }
                let w = if frame.is_first_fragment && is_last_fragment {
                    raw_w.max(16.0)
                } else {
                    raw_w.max(8.0)
                };
                let x = if self.current.vertical_lr {
                    *start_x
                } else {
                    *start_x - w
                };
                let y = self.current.vertical_top() + *top_indent_pt;
                let h = (self.current.vertical_inline_h() - *top_indent_pt).max(24.0);
                let radii = if (frame.is_first_fragment && is_last_fragment)
                    || frame.spec.clone_decorations
                {
                    if frame.spec.radii_pt.iter().any(|&r| r > 0.0) {
                        frame.spec.radii_pt
                    } else {
                        [frame.spec.radius_pt; 4]
                    }
                } else {
                    [0.0; 4]
                };
                if frame.spec.fill.is_some()
                    || frame.spec.background_image.is_some()
                    || frame.spec.stroke.is_some()
                    || frame.spec.box_shadow.is_some()
                {
                    let idx = frame.bg_insert_idx.min(self.current.items.len());
                    let frame_rect = RectPt { x, y, w, h };
                    let uniform_r = radii.into_iter().fold(0.0_f32, f32::max);
                    let mut chrome_items = Vec::new();
                    emit_box_drop_shadows(
                        &mut chrome_items,
                        frame_rect,
                        uniform_r,
                        frame.spec.box_shadow.as_deref(),
                        12.0,
                    );
                    chrome_items.extend(make_box_chrome_items_with_bg(
                        frame_rect,
                        radii,
                        frame.spec.fill.clone(),
                        frame
                            .spec
                            .background_image
                            .as_deref()
                            .map(|image| BgImageSpec {
                                image,
                                size: frame.spec.background_size.as_deref(),
                                position: frame.spec.background_position.as_deref(),
                                repeat: frame.spec.background_repeat.as_deref(),
                            }),
                        frame.spec.stroke.clone(),
                        frame.spec.border_style,
                    ));
                    emit_box_inset_shadows(
                        &mut chrome_items,
                        frame_rect,
                        uniform_r,
                        frame.spec.box_shadow.as_deref(),
                        12.0,
                    );
                    for (off, item) in chrome_items.into_iter().enumerate() {
                        self.current.items.insert(
                            idx + off,
                            TaggedDrawItem {
                                tag: SemanticTag::Artifact,
                                item,
                            },
                        );
                    }
                }
                if let Some((ref bar_color, bar_w)) = frame.spec.accent_bar {
                    let bar_x = if self.current.vertical_lr {
                        *start_x + bar_w * 0.5
                    } else {
                        *start_x - bar_w * 0.5
                    };
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::Line {
                            x1: bar_x,
                            y1: y,
                            x2: bar_x,
                            y2: y + h,
                            color: bar_color.clone(),
                            width_pt: bar_w,
                        },
                    });
                }
            }
        }
    }

    pub(super) fn pop_container_frame(&mut self) {
        if let Some(frame) = self.active_frames.pop() {
            self.emit_container_frame_fragment(&frame, true);
        }
    }

    pub(super) fn close_active_frames_for_break(&mut self) {
        for idx in (0..self.active_frames.len()).rev() {
            let frame = self.active_frames[idx].clone();
            self.emit_container_frame_fragment(&frame, false);
        }
    }

    pub(super) fn reopen_active_frames_after_break(&mut self) {
        for frame in &mut self.active_frames {
            frame.is_first_fragment = false;
            frame.bg_insert_idx = self.current.items.len();
            match &mut frame.axis {
                ActiveContainerAxis::Horizontal { start_y, .. } => {
                    *start_y = self.current.cursor_y;
                    let cont_pad = if frame.spec.clone_decorations {
                        frame.spec.pad_block_start
                    } else {
                        frame.spec.pad_block_start.min(4.0)
                    };
                    self.current.cursor_y += cont_pad;
                }
                ActiveContainerAxis::Vertical { start_x, .. } => {
                    *start_x = self.current.cursor_x;
                    self.current.advance_vertical_cursor(6.0);
                }
            }
        }
    }
}
