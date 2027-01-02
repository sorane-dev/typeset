// SPDX-License-Identifier: MIT OR Apache-2.0

//! Local `taffy` Flex/Grid delegation for unfragmented containers and subtree measurement helpers.

use crate::{
    box_tree::{BoxId, BoxKind, LayoutBox, LogicalBoxTree, ReplacedKind},
    css::values::parse_length_percentage,
    font::FontBundle,
    inline::{ColorRgba, InlineSpan, PaintColor, layout_inline_spans, parse_css_paint_color},
    math::{MathEnv, layout_math, parse_mathml_xml},
    style::{
        AlignItemsStyle, BoxSizing, BreakInside, FlexDirectionStyle, FlexWrapStyle,
        JustifyContentStyle, ObjectFit, TextAlign,
    },
};

use super::{
    Paginator,
    types::{
        BgImageSpec, DomClassExt, DrawItem, RectPt, SemanticTag, SvgFontDb, TaggedDrawItem,
        collect_plain_text, contains_replaced, detect_raster_dimensions, emit_math_box,
        measure_svg_intrinsic_size, resolve_line_height_mult,
    },
};

const MAX_TAFFY_NEST_DEPTH: usize = 16;
const MAX_TAFFY_SUBTREE_DEPTH: usize = 64;
const MAX_TAFFY_LEN_PT: f32 = 14_400.0;
const MAX_GRID_TRACKS: usize = 64;

#[inline]
fn to_taffy_align_items(a: AlignItemsStyle) -> taffy::AlignItems {
    match a {
        AlignItemsStyle::Stretch => taffy::AlignItems::STRETCH,
        AlignItemsStyle::Start => taffy::AlignItems::START,
        AlignItemsStyle::End => taffy::AlignItems::END,
        AlignItemsStyle::Center => taffy::AlignItems::CENTER,
    }
}

#[inline]
fn to_taffy_box_sizing(bs: BoxSizing) -> taffy::BoxSizing {
    match bs {
        BoxSizing::BorderBox => taffy::BoxSizing::BorderBox,
        BoxSizing::ContentBox => taffy::BoxSizing::ContentBox,
    }
}

fn parse_grid_placement_part(raw: &str) -> taffy::GridPlacement<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return taffy::GridPlacement::Auto;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("span")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        let count = rest
            .split_ascii_whitespace()
            .find_map(|tok| tok.parse::<u16>().ok())
            .filter(|&n| n >= 1)
            .unwrap_or(1)
            .min(MAX_GRID_TRACKS as u16);
        return taffy::style_helpers::span(count);
    }
    if let Ok(line_num) = lower.parse::<i16>()
        && line_num != 0
    {
        let clamped = line_num.clamp(-(MAX_GRID_TRACKS as i16), MAX_GRID_TRACKS as i16);
        return taffy::style_helpers::line(clamped);
    }
    taffy::GridPlacement::Auto
}

fn parse_grid_placement(raw: &str) -> taffy::Line<taffy::GridPlacement<String>> {
    if let Some((start_s, end_s)) = raw.split_once('/') {
        taffy::Line {
            start: parse_grid_placement_part(start_s),
            end: parse_grid_placement_part(end_s),
        }
    } else {
        taffy::Line {
            start: parse_grid_placement_part(raw),
            end: taffy::GridPlacement::Auto,
        }
    }
}

#[inline]
fn sanitize_taffy_ratio(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1000.0)
    } else {
        fallback
    }
}

#[inline]
fn sanitize_taffy_aspect(v: Option<f32>) -> Option<f32> {
    v.filter(|r| r.is_finite() && *r > 0.0 && *r <= 1000.0)
}

impl Paginator<'_> {
    pub(super) fn layout_taffy_container(&mut self, b: &LayoutBox, indent_pt: f32) {
        let avail_w = (self.current.content_w() - indent_pt).max(48.0);
        let avail_h = self.current.content_h();
        let root_fs = self
            .doc
            .dom
            .document_element()
            .map(|_id| self.tree.boxes[0].style.font_size_pt)
            .unwrap_or(12.0);
        let container_w = b
            .style
            .inline_size
            .to_pt(b.style.font_size_pt, root_fs, Some(avail_w))
            .map(|w| w.clamp(1.0, avail_w))
            .unwrap_or(avail_w);
        let explicit_h = b
            .style
            .block_size
            .to_pt(b.style.font_size_pt, root_fs, Some(avail_h))
            .map(|h| h.clamp(1.0, avail_h));
        let min_h = b
            .style
            .min_block_size
            .and_then(|v| v.to_pt(b.style.font_size_pt, root_fs, Some(avail_h)))
            .map(|h| h.clamp(1.0, avail_h));
        let est_h = explicit_h.or(min_h).unwrap_or(0.0);

        if self.current.has_content
            && (explicit_h.is_some() || min_h.is_some())
            && est_h <= avail_h
            && est_h > self.current.remaining_h()
        {
            self.advance_column_or_page();
        }

        let origin_x = self.current.content_x() + indent_pt;
        let origin_y = self.current.cursor_y;

        let (total_h, bottom_y) = self.layout_taffy_in_bounds(
            b,
            origin_x,
            origin_y,
            container_w,
            explicit_h,
            min_h,
            true,
            indent_pt,
            0,
        );
        self.current.cursor_y = bottom_y.max(self.current.cursor_y);
        if total_h <= 0.0 && bottom_y <= origin_y {
            return;
        }
        self.current.has_content = true;
        self.current.mark_col_progress();
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_taffy_in_bounds(
        &mut self,
        b: &LayoutBox,
        origin_x: f32,
        origin_y: f32,
        container_w: f32,
        explicit_h: Option<f32>,
        min_h: Option<f32>,
        is_top_level: bool,
        indent_pt: f32,
        nest_depth: usize,
    ) -> (f32, f32) {
        use taffy::prelude::*;

        if nest_depth >= MAX_TAFFY_NEST_DEPTH {
            let h = explicit_h.or(min_h).unwrap_or(0.0);
            return (h, origin_y + h);
        }
        let container_w = if container_w.is_finite() {
            container_w.clamp(1.0, MAX_TAFFY_LEN_PT)
        } else {
            72.0
        };

        let children: Vec<BoxId> = b
            .children
            .iter()
            .copied()
            .filter(|&cid| !is_empty_whitespace_box(self.tree, cid))
            .collect();
        if children.is_empty() {
            let h = explicit_h.or(min_h).unwrap_or(0.0);
            return (h, origin_y + h);
        }

        let root_fs = self
            .doc
            .dom
            .document_element()
            .map(|_id| self.tree.boxes[0].style.font_size_pt)
            .unwrap_or(12.0);
        let col_gap = b.style.column_gap_pt.unwrap_or(0.0).clamp(0.0, 1000.0);
        let row_gap = b.style.row_gap_pt.unwrap_or(col_gap).clamp(0.0, 1000.0);
        let eff_h = explicit_h.or(min_h);

        let mut taffy: TaffyTree<BoxId> = TaffyTree::new();
        let mut child_nodes = Vec::with_capacity(children.len());
        for &cid in &children {
            let cs = &self.tree.get(cid).style;
            let leaf_w = cs
                .inline_size
                .to_pt(cs.font_size_pt, root_fs, Some(container_w))
                .map(|w| Dimension::length(w.clamp(1.0, container_w)))
                .unwrap_or_else(Dimension::auto);
            let leaf_h = cs
                .block_size
                .to_pt(cs.font_size_pt, root_fs, eff_h)
                .map(|h| Dimension::length(h.clamp(0.0, MAX_TAFFY_LEN_PT)))
                .unwrap_or_else(Dimension::auto);
            let leaf_min_w = cs
                .min_inline_size
                .and_then(|v| v.to_pt(cs.font_size_pt, root_fs, Some(container_w)))
                .map(|w| LengthPercentageAuto::length(w.clamp(0.0, container_w)))
                .unwrap_or_else(LengthPercentageAuto::auto);
            let leaf_max_w = cs
                .max_inline_size
                .and_then(|v| v.to_pt(cs.font_size_pt, root_fs, Some(container_w)))
                .map(|w| LengthPercentageAuto::length(w.clamp(1.0, container_w)))
                .unwrap_or_else(LengthPercentageAuto::auto);
            let leaf_min_h = cs
                .min_block_size
                .and_then(|v| v.to_pt(cs.font_size_pt, root_fs, eff_h))
                .map(|h| LengthPercentageAuto::length(h.clamp(0.0, MAX_TAFFY_LEN_PT)))
                .unwrap_or_else(LengthPercentageAuto::auto);
            let leaf_max_h = cs
                .max_block_size
                .and_then(|v| v.to_pt(cs.font_size_pt, root_fs, eff_h))
                .map(|h| LengthPercentageAuto::length(h.clamp(0.0, MAX_TAFFY_LEN_PT)))
                .unwrap_or_else(LengthPercentageAuto::auto);
            let leaf_margin = taffy::Rect {
                left: LengthPercentageAuto::length(
                    cs.margin
                        .inline_start
                        .to_pt(cs.font_size_pt, root_fs, Some(container_w))
                        .unwrap_or(0.0)
                        .clamp(0.0, MAX_TAFFY_LEN_PT),
                ),
                right: LengthPercentageAuto::length(
                    cs.margin
                        .inline_end
                        .to_pt(cs.font_size_pt, root_fs, Some(container_w))
                        .unwrap_or(0.0)
                        .clamp(0.0, MAX_TAFFY_LEN_PT),
                ),
                top: LengthPercentageAuto::length(
                    cs.margin
                        .block_start
                        .to_pt(cs.font_size_pt, root_fs, eff_h)
                        .unwrap_or(0.0)
                        .clamp(0.0, MAX_TAFFY_LEN_PT),
                ),
                bottom: LengthPercentageAuto::length(
                    cs.margin
                        .block_end
                        .to_pt(cs.font_size_pt, root_fs, eff_h)
                        .unwrap_or(0.0)
                        .clamp(0.0, MAX_TAFFY_LEN_PT),
                ),
            };
            let leaf_grid_column =
                cs.grid_column()
                    .map(parse_grid_placement)
                    .unwrap_or(taffy::Line {
                        start: taffy::GridPlacement::Auto,
                        end: taffy::GridPlacement::Auto,
                    });
            let leaf_grid_row = cs
                .grid_row()
                .map(parse_grid_placement)
                .unwrap_or(taffy::Line {
                    start: taffy::GridPlacement::Auto,
                    end: taffy::GridPlacement::Auto,
                });
            let leaf_style = Style {
                box_sizing: to_taffy_box_sizing(cs.box_sizing()),
                flex_grow: sanitize_taffy_ratio(cs.flex_grow, 0.0),
                flex_shrink: sanitize_taffy_ratio(cs.flex_shrink, 1.0),
                align_self: cs.align_self().map(to_taffy_align_items),
                grid_column: leaf_grid_column,
                grid_row: leaf_grid_row,
                aspect_ratio: sanitize_taffy_aspect(cs.aspect_ratio()),
                size: Size {
                    width: leaf_w,
                    height: leaf_h,
                },
                min_size: Size {
                    width: leaf_min_w,
                    height: leaf_min_h,
                },
                max_size: Size {
                    width: leaf_max_w,
                    height: leaf_max_h,
                },
                margin: leaf_margin,
                ..Default::default()
            };
            let Ok(nid) = taffy.new_leaf_with_context(leaf_style, cid) else {
                let h = eff_h.unwrap_or(0.0);
                return (h, origin_y + h);
            };
            child_nodes.push((nid, cid));
        }

        let root_padding = if is_top_level {
            taffy::Rect {
                left: taffy::LengthPercentage::length(
                    b.style
                        .padding
                        .inline_start
                        .to_pt(b.style.font_size_pt, root_fs, Some(container_w))
                        .unwrap_or(0.0)
                        .clamp(0.0, MAX_TAFFY_LEN_PT),
                ),
                right: taffy::LengthPercentage::length(
                    b.style
                        .padding
                        .inline_end
                        .to_pt(b.style.font_size_pt, root_fs, Some(container_w))
                        .unwrap_or(0.0)
                        .clamp(0.0, MAX_TAFFY_LEN_PT),
                ),
                top: taffy::LengthPercentage::length(
                    b.style
                        .padding
                        .block_start
                        .to_pt(b.style.font_size_pt, root_fs, eff_h)
                        .unwrap_or(0.0)
                        .clamp(0.0, MAX_TAFFY_LEN_PT),
                ),
                bottom: taffy::LengthPercentage::length(
                    b.style
                        .padding
                        .block_end
                        .to_pt(b.style.font_size_pt, root_fs, eff_h)
                        .unwrap_or(0.0)
                        .clamp(0.0, MAX_TAFFY_LEN_PT),
                ),
            }
        } else {
            taffy::Rect::zero()
        };

        let mut root_style = Style {
            display: if matches!(b.kind, BoxKind::GridContainer) {
                taffy::Display::Grid
            } else {
                taffy::Display::Flex
            },
            box_sizing: to_taffy_box_sizing(b.style.box_sizing()),
            aspect_ratio: sanitize_taffy_aspect(b.style.aspect_ratio()),
            size: Size {
                width: Dimension::length(container_w),
                height: explicit_h.map_or_else(Dimension::auto, Dimension::length),
            },
            min_size: Size {
                width: LengthPercentageAuto::auto(),
                height: min_h.map_or_else(LengthPercentageAuto::auto, LengthPercentageAuto::length),
            },
            padding: root_padding,
            gap: Size {
                width: LengthPercentage::length(col_gap),
                height: LengthPercentage::length(row_gap),
            },
            flex_direction: match b.style.flex_direction {
                FlexDirectionStyle::Row => FlexDirection::Row,
                FlexDirectionStyle::RowReverse => FlexDirection::RowReverse,
                FlexDirectionStyle::Column => FlexDirection::Column,
                FlexDirectionStyle::ColumnReverse => FlexDirection::ColumnReverse,
            },
            flex_wrap: match b.style.flex_wrap {
                FlexWrapStyle::NoWrap => FlexWrap::NoWrap,
                FlexWrapStyle::Wrap => FlexWrap::Wrap,
                FlexWrapStyle::WrapReverse => FlexWrap::WrapReverse,
            },
            align_items: to_taffy_align_items(b.style.align_items),
            justify_items: b
                .style
                .justify_items()
                .map(to_taffy_align_items)
                .unwrap_or_default(),
            justify_content: match b.style.justify_content {
                JustifyContentStyle::Start => JustifyContent::START,
                JustifyContentStyle::End => JustifyContent::END,
                JustifyContentStyle::Center => JustifyContent::CENTER,
                JustifyContentStyle::SpaceBetween => JustifyContent::SPACE_BETWEEN,
                JustifyContentStyle::SpaceAround => JustifyContent::SPACE_AROUND,
                JustifyContentStyle::SpaceEvenly => JustifyContent::SPACE_EVENLY,
            },
            ..Default::default()
        };

        if matches!(b.kind, BoxKind::GridContainer) {
            let spec = b
                .style
                .grid_template_columns
                .as_deref()
                .unwrap_or("repeat(2, 1fr)");
            root_style.grid_template_columns =
                parse_grid_template_columns(spec, b.style.font_size_pt, root_fs, container_w);
            if let Some(row_spec) = b.style.grid_template_rows() {
                root_style.grid_template_rows = parse_grid_template_columns(
                    row_spec,
                    b.style.font_size_pt,
                    root_fs,
                    eff_h.unwrap_or(container_w),
                );
            }
        }

        let taffy_children: Vec<taffy::NodeId> = child_nodes.iter().map(|(n, _)| *n).collect();
        let Ok(root) = taffy.new_with_children(root_style, &taffy_children) else {
            let h = eff_h.unwrap_or(0.0);
            return (h, origin_y + h);
        };

        let tree_ref = self.tree;
        let fonts_ref = self.fonts;
        let usvg_ref = &self.usvg_fontdb;
        let avail_h_space = eff_h.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite);
        let is_row_flex = matches!(b.kind, BoxKind::FlexContainer)
            && matches!(
                b.style.flex_direction,
                FlexDirectionStyle::Row | FlexDirectionStyle::RowReverse
            );
        let _ = taffy.compute_layout_with_measure(
            root,
            Size {
                width: AvailableSpace::Definite(container_w),
                height: avail_h_space,
            },
            |inputs, _nid, ctx, _style| {
                let Some(&cid) = ctx.as_deref() else {
                    return taffy::LayoutOutput::HIDDEN;
                };
                let child = tree_ref.get(cid);
                let known = inputs.known_dimensions;
                let avail = inputs.available_space;
                let probe_w = known
                    .width
                    .unwrap_or(match avail.width {
                        AvailableSpace::Definite(w) => w,
                        AvailableSpace::MinContent => 72.0,
                        AvailableSpace::MaxContent => container_w,
                    })
                    .max(1.0);
                let want_fit_content = known.width.is_none()
                    && (is_row_flex
                        || !matches!(
                            child.kind,
                            BoxKind::Block | BoxKind::FlexContainer | BoxKind::GridContainer
                        ))
                    && child.style.inline_size == crate::css::values::LengthPercentage::Auto
                    && child.style.flex_grow == 0.0
                    && !matches!(child.kind, BoxKind::FlexContainer | BoxKind::GridContainer);
                let measure_w = if want_fit_content {
                    let nat = measure_natural_inline_width(tree_ref, cid, probe_w, fonts_ref);
                    if nat > 0.0 && nat < probe_w {
                        nat
                    } else {
                        probe_w
                    }
                } else {
                    probe_w
                };
                let avail_child_h = known.height.or(eff_h);
                let h = measure_box_in_width(
                    tree_ref,
                    cid,
                    measure_w,
                    avail_child_h,
                    fonts_ref,
                    usvg_ref,
                );
                taffy::LayoutOutput::from_outer_size(Size {
                    width: known.width.unwrap_or(measure_w),
                    height: known.height.unwrap_or(h),
                })
            },
        );

        let total_h = taffy
            .layout(root)
            .map(|l| l.size.height)
            .unwrap_or(eff_h.unwrap_or(16.0))
            .max(eff_h.unwrap_or(12.0));
        let fits_current = total_h <= self.current.remaining_h();
        let keep_together = matches!(b.style.break_inside, BreakInside::Avoid)
            && total_h <= self.current.content_h();
        if is_top_level
            && !fits_current
            && (eff_h.is_none() && total_h <= self.current.content_h() || keep_together)
            && self.current.has_content
        {
            self.advance_column_or_page();
        }
        let draw_origin_y = if is_top_level {
            self.current.cursor_y
        } else {
            origin_y
        };
        if is_top_level {
            self.update_anchor(b);
        }

        let draw_background = |this: &mut Self, rect_h: f32| {
            let bg = b
                .style
                .background_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .filter(|c| c.alpha() > 0);
            let stroke_w = b.style.border_width.block_start;
            let stroke = if stroke_w > 0.0 {
                let bc = b
                    .style
                    .border_color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or_else(|| PaintColor::rgb(205, 212, 224));
                Some((bc, stroke_w.clamp(0.5, 4.0)))
            } else {
                None
            };
            if bg.is_some() || b.style.background_image.is_some() || stroke.is_some() {
                let radii = if b.style.border_radii_pt.iter().any(|&r| r > 0.0) {
                    b.style.border_radii_pt
                } else {
                    [b.style.border_radius_pt; 4]
                };
                let bg_spec = b
                    .style
                    .background_image
                    .as_deref()
                    .map(|image| BgImageSpec {
                        image,
                        size: b.style.background_size(),
                        position: b.style.background_position(),
                        repeat: b.style.background_repeat(),
                    });
                for item in super::types::make_box_chrome_items_with_bg(
                    RectPt {
                        x: origin_x,
                        y: draw_origin_y,
                        w: container_w,
                        h: rect_h,
                    },
                    radii,
                    bg,
                    bg_spec,
                    stroke,
                    b.style.border_style,
                ) {
                    this.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item,
                    });
                }
            }
        };

        if !is_top_level
            || eff_h.is_some()
            || total_h <= self.current.remaining_h()
            || keep_together
        {
            let opacity = b.style.opacity();
            let item_start_idx = self.current.items.len();
            if is_top_level {
                draw_background(self, total_h);
            }
            let mut actual_bottom_y = draw_origin_y + total_h;

            for (nid, cid) in child_nodes {
                let Ok(cl) = taffy.layout(nid) else {
                    continue;
                };
                let rect = RectPt {
                    x: origin_x + cl.location.x,
                    y: draw_origin_y + cl.location.y,
                    w: cl.size.width.max(1.0),
                    h: cl.size.height.max(1.0),
                };
                let child_bottom = self.render_box_in_rect_depth(cid, rect, nest_depth + 1);
                actual_bottom_y = actual_bottom_y.max(child_bottom);
            }
            if opacity < 0.999 && item_start_idx < self.current.items.len() {
                super::types::apply_opacity_to_draw_items(
                    &mut self.current.items[item_start_idx..],
                    opacity,
                );
            }
            let end_y = if is_top_level {
                (draw_origin_y + total_h).max(actual_bottom_y) + 8.0
            } else {
                actual_bottom_y
            };
            return (total_h, end_y);
        }

        // Row-band pagination for tall Flex/Grid containers that span multiple pages or columns.
        let mut laid_out: Vec<(BoxId, RectPt)> = child_nodes
            .into_iter()
            .filter_map(|(nid, cid)| {
                taffy.layout(nid).ok().map(|cl| {
                    (
                        cid,
                        RectPt {
                            x: cl.location.x,
                            y: cl.location.y,
                            w: cl.size.width.max(1.0),
                            h: cl.size.height.max(1.0),
                        },
                    )
                })
            })
            .collect();
        laid_out.sort_by(|a, b| {
            a.1.y
                .total_cmp(&b.1.y)
                .then_with(|| a.1.x.total_cmp(&b.1.x))
        });

        struct RowBand {
            top: f32,
            bottom: f32,
            items: Vec<(BoxId, RectPt)>,
        }

        let mut rows: Vec<RowBand> = Vec::new();
        for (cid, r) in laid_out {
            if let Some(last) = rows.last_mut()
                && r.y < last.bottom - 0.5
            {
                last.bottom = last.bottom.max(r.y + r.h);
                last.items.push((cid, r));
            } else {
                rows.push(RowBand {
                    top: r.y,
                    bottom: r.y + r.h,
                    items: vec![(cid, r)],
                });
            }
        }

        let mut prev_row_bottom = 0.0_f32;
        for (idx, row) in rows.into_iter().enumerate() {
            let row_h = (row.bottom - row.top).max(1.0);
            let gap_before = if idx == 0 {
                row.top.max(0.0)
            } else {
                (row.top - prev_row_bottom).max(0.0)
            };
            if self.current.has_content && gap_before + row_h > self.current.remaining_h() {
                self.advance_column_or_page();
            }
            let row_origin_y = if !self.current.has_content {
                self.current.cursor_y
            } else {
                self.current.cursor_y + gap_before
            };
            let mut actual_row_bottom = row_origin_y + row_h;
            for (cid, r) in row.items {
                let rect = RectPt {
                    x: self.current.content_x() + indent_pt + r.x,
                    y: row_origin_y + (r.y - row.top),
                    w: r.w,
                    h: r.h,
                };
                let child_bottom = self.render_box_in_rect_depth(cid, rect, nest_depth + 1);
                actual_row_bottom = actual_row_bottom.max(child_bottom);
            }
            prev_row_bottom = row.bottom;
            self.current.cursor_y = actual_row_bottom;
            self.current.has_content = true;
            self.current.mark_col_progress();
        }
        (total_h, self.current.cursor_y + 8.0)
    }

    fn render_box_in_rect_depth(&mut self, box_id: BoxId, rect: RectPt, nest_depth: usize) -> f32 {
        if nest_depth >= MAX_TAFFY_NEST_DEPTH {
            return rect.y + rect.h;
        }
        let b = self.tree.get(box_id);
        let saved_y = self.current.cursor_y;
        self.current.cursor_y = rect.y;
        self.record_anchor(b);
        self.current.cursor_y = saved_y;

        let opacity = b.style.opacity();
        let item_start_idx = self.current.items.len();

        let is_sorane_card = self.doc.dom.is_some_class(b.dom_node, "sorane-card");
        let has_explicit_border = b.style.border_width.block_start > 0.0;
        let has_bg = b.style.background_color.is_some() || b.style.background_image.is_some();
        let is_card = is_sorane_card || has_explicit_border;

        if has_bg || is_card {
            let fill = b
                .style
                .background_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .filter(|c| c.alpha() > 0)
                .or_else(|| is_sorane_card.then(|| PaintColor::rgb(250, 251, 253)));
            let stroke = if has_explicit_border || is_sorane_card {
                let stroke_w = if has_explicit_border {
                    b.style.border_width.block_start.clamp(0.5, 2.0)
                } else {
                    0.6
                };
                let stroke_color = b
                    .style
                    .border_color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or_else(|| PaintColor::rgb(205, 212, 224));
                Some((stroke_color, stroke_w))
            } else {
                None
            };
            if b.style.visibility() == crate::style::Visibility::Visible
                && (fill.is_some() || b.style.background_image.is_some() || stroke.is_some())
            {
                let radii = if b.style.border_radii_pt.iter().any(|&r| r > 0.0) {
                    b.style.border_radii_pt
                } else {
                    [b.style.border_radius_pt; 4]
                };
                let bg_spec = b
                    .style
                    .background_image
                    .as_deref()
                    .map(|image| BgImageSpec {
                        image,
                        size: b.style.background_size(),
                        position: b.style.background_position(),
                        repeat: b.style.background_repeat(),
                    });
                for item in super::types::make_box_chrome_items_with_bg(
                    rect,
                    radii,
                    fill,
                    bg_spec,
                    stroke,
                    b.style.border_style,
                ) {
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item,
                    });
                }
            }
        }

        let (pad_l, pad_r, pad_t, pad_b) = resolved_inner_padding_4(b, is_card);
        let inner_x = rect.x + pad_l;
        let inner_y = rect.y + pad_t;
        let inner_w = (rect.w - pad_l - pad_r).max(16.0);
        let inner_h = (rect.h - pad_t - pad_b).max(12.0);

        let bottom = if matches!(b.kind, BoxKind::FlexContainer | BoxKind::GridContainer) {
            let (nested_h, nested_bottom) = self.layout_taffy_in_bounds(
                b,
                inner_x,
                inner_y,
                inner_w,
                Some(inner_h),
                None,
                false,
                0.0,
                nest_depth + 1,
            );
            (rect.y + rect.h)
                .max(inner_y + nested_h + pad_b)
                .max(nested_bottom + pad_b)
        } else {
            let mut cur_y = inner_y;
            self.render_subtree_in_column_depth(
                box_id,
                inner_x,
                inner_w,
                Some(inner_h),
                &mut cur_y,
                nest_depth,
                0,
            );
            (rect.y + rect.h).max(cur_y + pad_b)
        };
        if opacity < 0.999 && item_start_idx < self.current.items.len() {
            super::types::apply_opacity_to_draw_items(
                &mut self.current.items[item_start_idx..],
                opacity,
            );
        }
        bottom
    }

    pub(super) fn render_subtree_in_column(
        &mut self,
        box_id: BoxId,
        x: f32,
        max_w: f32,
        avail_h: Option<f32>,
        cur_y: &mut f32,
    ) {
        self.render_subtree_in_column_depth(box_id, x, max_w, avail_h, cur_y, 0, 0);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_subtree_in_column_depth(
        &mut self,
        box_id: BoxId,
        x: f32,
        max_w: f32,
        avail_h: Option<f32>,
        cur_y: &mut f32,
        nest_depth: usize,
        depth: usize,
    ) {
        if depth >= MAX_TAFFY_SUBTREE_DEPTH {
            return;
        }
        let b = self.tree.get(box_id);
        if matches!(b.kind, BoxKind::FlexContainer | BoxKind::GridContainer) {
            let (nested_h, nested_bottom) = self.layout_taffy_in_bounds(
                b,
                x,
                *cur_y,
                max_w,
                None,
                None,
                false,
                0.0,
                nest_depth + 1,
            );
            *cur_y = (*cur_y + nested_h).max(nested_bottom);
            return;
        }
        if matches!(b.kind, BoxKind::Text(_)) {
            let mut spans = Vec::new();
            self.collect_inline_spans(box_id, &mut spans, false, false, None, false);
            let lines =
                layout_inline_spans(&spans, max_w, b.style.text_align, Some(1.4), self.fonts);
            for line in &lines {
                self.emit_line_at(line, x, *cur_y, &SemanticTag::Paragraph);
                *cur_y += line.line_height_pt;
            }
            return;
        }
        if let BoxKind::Replaced(ReplacedKind::Svg { ref xml }) = b.kind {
            if xml.len() > crate::svg_compat::MAX_SVG_BYTES {
                return;
            }
            let bytes = xml.as_bytes();
            let (iw, ih) = measure_svg_intrinsic_size(bytes, &self.usvg_fontdb, (120.0, 60.0));
            let (w, h, y_off) = fit_replaced_in_bounds(&b.style, iw, ih, max_w, avail_h);
            let frame = RectPt {
                x: x + (max_w - w) * 0.5,
                y: *cur_y + y_off,
                w,
                h,
            };
            let radius_pt = super::types::effective_replaced_radius(&b.style);
            let is_cover = b.style.object_fit == ObjectFit::Cover;
            let draw_rect = if is_cover {
                super::types::compute_cover_or_contain_rect(
                    frame,
                    iw,
                    ih,
                    true,
                    b.style.object_position(),
                )
            } else {
                frame
            };
            let needs_clip = is_cover || radius_pt > 0.05;
            if needs_clip {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPush {
                        rect: frame,
                        radius_pt,
                    },
                });
            }
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Figure { alt: String::new() },
                item: DrawItem::Svg {
                    rect: draw_rect,
                    svg_bytes: bytes.to_vec(),
                },
            });
            if needs_clip {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::ClipPop,
                });
            }
            *cur_y += h + y_off + 4.0;
            return;
        }
        if let BoxKind::Replaced(ReplacedKind::Image { ref src, ref alt }) = b.kind {
            if let Some((decoded, iw, ih)) = decode_data_uri_image(src, &self.usvg_fontdb) {
                let (w, h, y_off) = fit_replaced_in_bounds(&b.style, iw, ih, max_w, avail_h);
                let frame = RectPt {
                    x: x + (max_w - w) * 0.5,
                    y: *cur_y + y_off,
                    w,
                    h,
                };
                let radius_pt = super::types::effective_replaced_radius(&b.style);
                let is_cover = b.style.object_fit == ObjectFit::Cover;
                let draw_rect = if is_cover {
                    super::types::compute_cover_or_contain_rect(
                        frame,
                        iw,
                        ih,
                        true,
                        b.style.object_position(),
                    )
                } else {
                    frame
                };
                let needs_clip = is_cover || radius_pt > 0.05;
                if needs_clip {
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::ClipPush {
                            rect: frame,
                            radius_pt,
                        },
                    });
                }
                let item = match decoded {
                    DecodedDataImage::Svg(bytes) => DrawItem::Svg {
                        rect: draw_rect,
                        svg_bytes: bytes,
                    },
                    DecodedDataImage::Raster(data, format) => DrawItem::RasterImage {
                        rect: draw_rect,
                        data,
                        format,
                    },
                };
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Figure { alt: alt.clone() },
                    item,
                });
                if needs_clip {
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::ClipPop,
                    });
                }
                *cur_y += h + y_off + 6.0;
                self.current.has_content = true;
            }
            return;
        }
        if let BoxKind::Replaced(ReplacedKind::MathMl { ref xml }) = b.kind {
            if let Some(math_node) = parse_mathml_xml(xml) {
                let fs = b.style.font_size_pt.clamp(6.0, 28.0);
                let color = b
                    .style
                    .color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or(PaintColor::BLACK);
                let env = MathEnv {
                    base_font_size_pt: fs,
                    display_style: xml.contains("display=\"block\"")
                        || xml.contains("display='block'"),
                    script_level: 0,
                    cramped: false,
                    color,
                    font_family: b.style.font_family.clone(),
                    variant: None,
                    background: None,
                };
                let mut math = layout_math(&math_node, &env, self.fonts);
                if math.width_pt > max_w && max_w > 16.0 {
                    math.scale(max_w / math.width_pt);
                }
                let draw_x = x + ((max_w - math.width_pt) * 0.5).max(0.0);
                let baseline_y = *cur_y + math.ascent_pt + 2.0;
                emit_math_box(
                    &mut self.current.items,
                    &math,
                    draw_x,
                    baseline_y,
                    &SemanticTag::Paragraph,
                    None,
                );
                *cur_y += math.ascent_pt + math.descent_pt + 6.0;
                self.current.has_content = true;
            }
            return;
        }

        let tag = b.tag.as_deref().unwrap_or("");
        if matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
            let level = tag[1..].parse::<u8>().unwrap_or(3);
            let text = collect_plain_text(self.tree, b.id).trim().to_owned();
            if !text.is_empty() {
                let fs = b.style.font_size_pt.clamp(6.0, 72.0);
                let paint = b
                    .style
                    .color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or(PaintColor::BLACK);
                let lh = resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.3);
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
                    .unwrap_or(3.0)
                    .max(0.0);
                *cur_y += mt;
                let mut span = InlineSpan::plain_paint(text, fs, true, false, paint);
                span.font_family = b.style.font_family.clone();
                span.letter_spacing_pt = b.style.letter_spacing_pt;
                let lines =
                    layout_inline_spans(&[span], max_w, b.style.text_align, Some(lh), self.fonts);
                for line in &lines {
                    self.emit_line_at(line, x, *cur_y, &SemanticTag::Heading(level));
                    *cur_y += line.line_height_pt;
                }
                *cur_y += mb;
            }
            return;
        }

        if tag == "pre" {
            let text = collect_plain_text(self.tree, b.id);
            let trimmed = text.trim_end_matches('\n');
            if !trimmed.is_empty() {
                let mut span = InlineSpan::plain(
                    trimmed.to_owned(),
                    8.0,
                    false,
                    true,
                    ColorRgba::rgb(30, 35, 45),
                );
                span.preserve_whitespace = true;
                let lines =
                    layout_inline_spans(&[span], max_w, TextAlign::Left, Some(1.3), self.fonts);
                for line in &lines {
                    self.emit_line_at(line, x, *cur_y, &SemanticTag::Code);
                    *cur_y += line.line_height_pt;
                }
                *cur_y += 3.0;
            }
            return;
        }

        let has_block_or_replaced = b.children.iter().any(|&cid| {
            let child = self.tree.get(cid);
            child.kind.is_block_level() || contains_replaced(self.tree, cid)
        });
        if matches!(b.kind, BoxKind::AnonymousBlock)
            || matches!(tag, "p" | "li" | "dt" | "dd" | "figcaption" | "summary")
            || (!has_block_or_replaced && !b.children.is_empty())
        {
            let mut spans = Vec::new();
            let bold = tag == "dt" || self.doc.dom.is_some_class(b.dom_node, "sorane-card-title");
            self.collect_inline_spans(b.id, &mut spans, bold, false, None, false);
            if !spans
                .iter()
                .all(|s| s.text.trim().is_empty() && s.leader_pattern.is_none())
            {
                let fs = b.style.font_size_pt.clamp(6.0, 48.0);
                let lh = resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.4);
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
                    .unwrap_or(3.0)
                    .max(0.0);
                *cur_y += mt;
                let lines =
                    layout_inline_spans(&spans, max_w, b.style.text_align, Some(lh), self.fonts);
                let sem_tag = if tag == "li" {
                    SemanticTag::ListItem
                } else {
                    SemanticTag::Paragraph
                };
                for line in &lines {
                    self.emit_line_at(line, x, *cur_y, &sem_tag);
                    *cur_y += line.line_height_pt;
                }
                *cur_y += mb;
            }
            return;
        }

        for &cid in &b.children {
            let child = self.tree.get(cid);
            let saved_y = self.current.cursor_y;
            self.current.cursor_y = *cur_y;
            self.record_anchor(child);
            self.current.cursor_y = saved_y;
            self.render_subtree_in_column_depth(
                cid,
                x,
                max_w,
                avail_h,
                cur_y,
                nest_depth,
                depth + 1,
            );
        }
    }
}

pub(super) fn can_delegate_to_taffy(tree: &LogicalBoxTree, box_id: BoxId) -> bool {
    let b = tree.get(box_id);
    if b.children
        .iter()
        .all(|&cid| is_empty_whitespace_box(tree, cid))
    {
        return false;
    }
    for &cid in &b.children {
        if has_fragmentation_barrier(tree, cid) {
            return false;
        }
    }
    true
}

pub(super) fn has_fragmentation_barrier(tree: &LogicalBoxTree, box_id: BoxId) -> bool {
    has_fragmentation_barrier_depth(tree, box_id, 0)
}

fn has_fragmentation_barrier_depth(tree: &LogicalBoxTree, box_id: BoxId, depth: usize) -> bool {
    if depth >= MAX_TAFFY_SUBTREE_DEPTH {
        return true;
    }
    let b = tree.get(box_id);
    if matches!(b.kind, BoxKind::Footnote | BoxKind::Table)
        || b.style.break_before.forces_page_break()
        || b.style.break_after.forces_page_break()
        || b.style.page.is_some()
    {
        return true;
    }
    b.children
        .iter()
        .any(|&cid| has_fragmentation_barrier_depth(tree, cid, depth + 1))
}

pub(super) fn is_empty_whitespace_box(tree: &LogicalBoxTree, box_id: BoxId) -> bool {
    let b = tree.get(box_id);
    matches!(&b.kind, BoxKind::Text(t) if t.trim().is_empty())
}

pub(super) fn resolved_inner_padding_4(b: &LayoutBox, is_card: bool) -> (f32, f32, f32, f32) {
    let fs = b.style.font_size_pt;
    let default_pad = if is_card { 8.0 } else { 0.0 };
    let pad_l = b
        .style
        .padding
        .inline_start
        .to_pt(fs, 12.0, None)
        .unwrap_or(default_pad)
        .max(default_pad);
    let pad_r = b
        .style
        .padding
        .inline_end
        .to_pt(fs, 12.0, None)
        .unwrap_or(default_pad)
        .max(default_pad);
    let pad_t = b
        .style
        .padding
        .block_start
        .to_pt(fs, 12.0, None)
        .unwrap_or(default_pad)
        .max(default_pad);
    let pad_b = b
        .style
        .padding
        .block_end
        .to_pt(fs, 12.0, None)
        .unwrap_or(default_pad)
        .max(default_pad);
    (pad_l, pad_r, pad_t, pad_b)
}

fn fit_replaced_in_bounds(
    style: &crate::style::ComputedStyle,
    iw: f32,
    ih: f32,
    max_w: f32,
    avail_h: Option<f32>,
) -> (f32, f32, f32) {
    let fs = style.font_size_pt.clamp(6.0, 48.0);
    let eff_max_w = style
        .max_inline_size
        .and_then(|lp| lp.to_pt(fs, 12.0, Some(max_w)))
        .map_or(max_w, |m| m.min(max_w))
        .max(1.0);
    let eff_max_h = match (style.max_block_size, avail_h) {
        (Some(lp), ah) => lp.to_pt(fs, 12.0, ah).map(|m| match ah {
            Some(h) => m.min(h),
            None => m,
        }),
        (None, Some(h))
            if matches!(
                style.object_fit,
                ObjectFit::Contain | ObjectFit::ScaleDown | ObjectFit::Cover
            ) =>
        {
            Some(h)
        }
        (None, _) => None,
    };

    let exp_w = style.inline_size.to_pt(fs, 12.0, Some(max_w));
    let exp_h = style.block_size.to_pt(fs, 12.0, avail_h);
    if let (Some(ew), Some(eh)) = (exp_w, exp_h) {
        let mut w = ew.clamp(1.0, eff_max_w);
        let mut h = eh.max(1.0);
        if let Some(mh) = eff_max_h {
            h = h.min(mh.max(1.0));
        }
        if matches!(style.object_fit, ObjectFit::Contain | ObjectFit::ScaleDown) {
            let s = (w / iw.max(1.0)).min(h / ih.max(1.0));
            let s = if style.object_fit == ObjectFit::ScaleDown {
                s.min(1.0)
            } else {
                s
            };
            w = (iw * s).max(1.0);
            h = (ih * s).max(1.0);
        }
        let y_off = match avail_h {
            Some(ah)
                if matches!(style.object_fit, ObjectFit::Contain | ObjectFit::ScaleDown)
                    && ah > h =>
            {
                (ah - h) * 0.5
            }
            _ => 0.0,
        };
        return (w, h, y_off);
    }

    let mut scale = (eff_max_w / iw.max(1.0)).min(1.0);
    if let Some(mh) = eff_max_h {
        scale = scale.min(mh.max(1.0) / ih.max(1.0));
    }
    let w = (iw * scale).max(1.0);
    let h = (ih * scale).max(1.0);
    let y_off = match avail_h {
        Some(ah)
            if matches!(style.object_fit, ObjectFit::Contain | ObjectFit::ScaleDown) && ah > h =>
        {
            (ah - h) * 0.5
        }
        _ => 0.0,
    };
    (w, h, y_off)
}

fn measure_natural_inline_width(
    tree: &LogicalBoxTree,
    box_id: BoxId,
    max_w: f32,
    fonts: &FontBundle,
) -> f32 {
    let mut spans = Vec::new();
    collect_measure_spans(tree, box_id, &mut spans, false, false);
    if spans.iter().all(|s| s.text.trim().is_empty()) {
        return max_w;
    }
    let lines = layout_inline_spans(&spans, max_w, TextAlign::Left, Some(1.4), fonts);
    lines
        .iter()
        .map(|l| l.inline_size_pt)
        .fold(0.0_f32, f32::max)
        .clamp(1.0, max_w.max(1.0))
}

pub(super) fn measure_box_in_width(
    tree: &LogicalBoxTree,
    box_id: BoxId,
    max_w: f32,
    avail_h: Option<f32>,
    fonts: &FontBundle,
    usvg_fontdb: &SvgFontDb,
) -> f32 {
    measure_box_in_width_depth(tree, box_id, max_w, avail_h, fonts, usvg_fontdb, 0)
}

fn measure_box_in_width_depth(
    tree: &LogicalBoxTree,
    box_id: BoxId,
    max_w: f32,
    avail_h: Option<f32>,
    fonts: &FontBundle,
    usvg_fontdb: &SvgFontDb,
    depth: usize,
) -> f32 {
    if depth >= MAX_TAFFY_SUBTREE_DEPTH {
        return 14.0;
    }
    let b = tree.get(box_id);
    let is_card = b.style.border_width.block_start > 0.0;
    let (pad_l, pad_r, pad_t, pad_b) = resolved_inner_padding_4(b, is_card);
    let inner_w = (max_w - pad_l - pad_r).max(16.0);
    let inner_h_avail = avail_h.map(|h| (h - pad_t - pad_b).max(1.0));
    let inner_h = measure_subtree_height_depth(
        tree,
        box_id,
        inner_w,
        inner_h_avail,
        fonts,
        usvg_fontdb,
        depth + 1,
    );
    (inner_h + pad_t + pad_b).max(14.0)
}

fn measure_subtree_height_depth(
    tree: &LogicalBoxTree,
    box_id: BoxId,
    max_w: f32,
    avail_h: Option<f32>,
    fonts: &FontBundle,
    usvg_fontdb: &SvgFontDb,
    depth: usize,
) -> f32 {
    if depth >= MAX_TAFFY_SUBTREE_DEPTH {
        return 0.0;
    }
    let b = tree.get(box_id);
    if matches!(b.kind, BoxKind::FlexContainer | BoxKind::GridContainer) {
        let non_ws: Vec<BoxId> = b
            .children
            .iter()
            .copied()
            .filter(|&cid| !is_empty_whitespace_box(tree, cid))
            .collect();
        if non_ws.is_empty() {
            return 0.0;
        }
        let col_gap = b.style.column_gap_pt.unwrap_or(0.0).clamp(0.0, 1000.0);
        let row_gap = b.style.row_gap_pt.unwrap_or(col_gap).clamp(0.0, 1000.0);
        let is_row = matches!(b.kind, BoxKind::GridContainer)
            || matches!(
                b.style.flex_direction,
                FlexDirectionStyle::Row | FlexDirectionStyle::RowReverse
            );
        if is_row {
            let n = non_ws.len() as f32;
            let cell_w = ((max_w - col_gap * (n - 1.0).max(0.0)) / n.max(1.0)).max(16.0);
            return non_ws
                .iter()
                .map(|&cid| {
                    measure_box_in_width_depth(
                        tree,
                        cid,
                        cell_w,
                        avail_h,
                        fonts,
                        usvg_fontdb,
                        depth + 1,
                    )
                })
                .fold(0.0_f32, f32::max);
        }
        let total_gap = row_gap * (non_ws.len().saturating_sub(1) as f32);
        return total_gap
            + non_ws
                .iter()
                .map(|&cid| {
                    measure_box_in_width_depth(
                        tree,
                        cid,
                        max_w,
                        avail_h,
                        fonts,
                        usvg_fontdb,
                        depth + 1,
                    )
                })
                .sum::<f32>();
    }
    if matches!(b.kind, BoxKind::Text(_)) {
        let mut spans = Vec::new();
        collect_measure_spans(tree, box_id, &mut spans, false, false);
        let lines = layout_inline_spans(&spans, max_w, b.style.text_align, Some(1.4), fonts);
        return lines.iter().map(|l| l.line_height_pt).sum();
    }
    if let BoxKind::Replaced(ReplacedKind::Svg { ref xml }) = b.kind {
        if xml.len() > crate::svg_compat::MAX_SVG_BYTES {
            return 0.0;
        }
        let (iw, ih) = measure_svg_intrinsic_size(xml.as_bytes(), usvg_fontdb, (120.0, 60.0));
        let (_, h, _) = fit_replaced_in_bounds(&b.style, iw, ih, max_w, avail_h);
        return h + 4.0;
    }
    if let BoxKind::Replaced(ReplacedKind::Image { ref src, .. }) = b.kind {
        if let Some((_, iw, ih)) = decode_data_uri_image(src, usvg_fontdb) {
            let (_, h, _) = fit_replaced_in_bounds(&b.style, iw, ih, max_w, avail_h);
            return h + 6.0;
        }
        return 0.0;
    }
    if let BoxKind::Replaced(ReplacedKind::MathMl { ref xml }) = b.kind {
        if let Some(math_node) = parse_mathml_xml(xml) {
            let fs = b.style.font_size_pt.clamp(6.0, 28.0);
            let color = b
                .style
                .color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or(PaintColor::BLACK);
            let env = MathEnv {
                base_font_size_pt: fs,
                display_style: xml.contains("display=\"block\"") || xml.contains("display='block'"),
                script_level: 0,
                cramped: false,
                color,
                font_family: b.style.font_family.clone(),
                variant: None,
                background: None,
            };
            let mut math = layout_math(&math_node, &env, fonts);
            if math.width_pt > max_w && max_w > 16.0 {
                math.scale(max_w / math.width_pt);
            }
            return math.ascent_pt + math.descent_pt + 6.0;
        }
        return 0.0;
    }
    let tag = b.tag.as_deref().unwrap_or("");
    if matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
        let text = collect_plain_text(tree, b.id).trim().to_owned();
        if text.is_empty() {
            return 0.0;
        }
        let fs = b.style.font_size_pt.clamp(6.0, 72.0);
        let lh = resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.3);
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
            .unwrap_or(3.0)
            .max(0.0);
        let mut span = InlineSpan::plain(text, fs, true, false, ColorRgba::BLACK);
        span.font_family = b.style.font_family.clone();
        span.letter_spacing_pt = b.style.letter_spacing_pt;
        let lines = layout_inline_spans(&[span], max_w, b.style.text_align, Some(lh), fonts);
        return lines.iter().map(|l| l.line_height_pt).sum::<f32>() + mt + mb;
    }
    if tag == "pre" {
        let text = collect_plain_text(tree, b.id);
        let trimmed = text.trim_end_matches('\n');
        if trimmed.is_empty() {
            return 0.0;
        }
        let mut span = InlineSpan::plain(
            trimmed.to_owned(),
            8.0,
            false,
            true,
            ColorRgba::rgb(30, 35, 45),
        );
        span.preserve_whitespace = true;
        let lines = layout_inline_spans(&[span], max_w, TextAlign::Left, Some(1.3), fonts);
        return lines.iter().map(|l| l.line_height_pt).sum::<f32>() + 3.0;
    }
    let has_block_or_replaced = b.children.iter().any(|&cid| {
        let child = tree.get(cid);
        child.kind.is_block_level() || contains_replaced(tree, cid)
    });
    if matches!(b.kind, BoxKind::AnonymousBlock)
        || matches!(tag, "p" | "li" | "dt" | "dd" | "figcaption" | "summary")
        || (!has_block_or_replaced && !b.children.is_empty())
    {
        let mut spans = Vec::new();
        collect_measure_spans(tree, b.id, &mut spans, tag == "dt", false);
        if spans.iter().all(|s| s.text.trim().is_empty()) {
            return 0.0;
        }
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let lh = resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.4);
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
            .unwrap_or(3.0)
            .max(0.0);
        let lines = layout_inline_spans(&spans, max_w, b.style.text_align, Some(lh), fonts);
        return lines.iter().map(|l| l.line_height_pt).sum::<f32>() + mt + mb;
    }
    b.children
        .iter()
        .map(|&cid| {
            measure_subtree_height_depth(tree, cid, max_w, avail_h, fonts, usvg_fontdb, depth + 1)
        })
        .sum()
}

pub(super) fn collect_measure_spans(
    tree: &LogicalBoxTree,
    box_id: BoxId,
    out: &mut Vec<InlineSpan>,
    bold: bool,
    mono: bool,
) {
    collect_measure_spans_depth(tree, box_id, out, bold, mono, 0);
}

fn collect_measure_spans_depth(
    tree: &LogicalBoxTree,
    box_id: BoxId,
    out: &mut Vec<InlineSpan>,
    bold: bool,
    mono: bool,
    depth: usize,
) {
    if depth >= MAX_TAFFY_SUBTREE_DEPTH {
        return;
    }
    let b = tree.get(box_id);
    if matches!(b.kind, BoxKind::LineBreak) {
        let mut s = InlineSpan::plain(
            "\n".to_owned(),
            b.style.font_size_pt,
            bold,
            mono,
            ColorRgba::BLACK,
        );
        s.preserve_whitespace = true;
        out.push(s);
        return;
    }
    if let BoxKind::Text(ref t) = b.kind {
        let mut s = InlineSpan::plain(
            t.clone(),
            b.style.font_size_pt.clamp(6.0, 24.0),
            bold,
            mono,
            ColorRgba::BLACK,
        );
        s.preserve_whitespace = matches!(b.style.white_space.as_str(), "pre" | "pre-wrap");
        out.push(s);
        return;
    }
    let next_bold = bold
        || b.style.font_weight >= 600
        || matches!(b.tag.as_deref(), Some("strong" | "b" | "th"));
    let next_mono = mono || matches!(b.tag.as_deref(), Some("code" | "kbd" | "samp" | "pre"));
    for &cid in &b.children {
        collect_measure_spans_depth(tree, cid, out, next_bold, next_mono, depth + 1);
    }
}

pub(super) fn split_top_level_tracks(raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    for (i, ch) in raw.char_indices() {
        match ch {
            '(' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => {
                depth = depth.saturating_sub(1);
            }
            c if c.is_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    out.push(&raw[s..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(s) = start {
        out.push(&raw[s..]);
    }
    out
}

pub(super) fn split_top_level_two_args(raw: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    for (i, ch) in raw.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => return Some((raw[..i].trim(), raw[i + 1..].trim())),
            _ => {}
        }
    }
    None
}

pub(super) fn parse_grid_template_columns(
    raw: &str,
    fs: f32,
    root_fs: f32,
    container_w: f32,
) -> Vec<taffy::GridTemplateComponent<String>> {
    use taffy::style_helpers::{evenly_sized_tracks, flex, repeat};

    let tokens = split_top_level_tracks(raw.trim());
    let mut tracks = Vec::new();
    let mut expanded_count = 0usize;
    for tok in tokens {
        if expanded_count >= MAX_GRID_TRACKS {
            break;
        }
        let lower = tok.to_ascii_lowercase();
        if let Some(inner) = lower
            .strip_prefix("repeat(")
            .and_then(|s| s.strip_suffix(')'))
            && let Some((count_s, track_s)) = split_top_level_two_args(inner)
        {
            if matches!(count_s, "auto-fit" | "auto-fill") {
                let min_pt = extract_min_length_pt(track_s, fs, root_fs, container_w)
                    .unwrap_or(15.0 * root_fs);
                let cols = ((container_w / min_pt.max(72.0)).floor().max(1.0) as u16)
                    .min(MAX_GRID_TRACKS as u16);
                return evenly_sized_tracks(cols);
            }
            if let Ok(n) = count_s.parse::<u16>()
                && n >= 1
            {
                let rem = MAX_GRID_TRACKS.saturating_sub(expanded_count);
                let capped = usize::from(n.min(12)).min(rem) as u16;
                if capped > 0 {
                    let nr = parse_non_repeated_track(track_s, fs, root_fs);
                    tracks.push(repeat(capped, vec![nr]));
                    expanded_count += usize::from(capped);
                }
                continue;
            }
        }
        tracks.push(taffy::GridTemplateComponent::Single(
            parse_non_repeated_track(&lower, fs, root_fs),
        ));
        expanded_count += 1;
    }
    if tracks.is_empty() {
        vec![flex(1.0_f32)]
    } else {
        tracks
    }
}

pub(super) fn extract_min_length_pt(
    raw: &str,
    fs: f32,
    root_fs: f32,
    container_w: f32,
) -> Option<f32> {
    let lower = raw.trim().to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("minmax(")
        .and_then(|s| s.strip_suffix(')'))
        && let Some((min_s, _)) = split_top_level_two_args(inner)
    {
        if let Some(mi) = min_s.strip_prefix("min(").and_then(|s| s.strip_suffix(')'))
            && let Some((a, b)) = split_top_level_two_args(mi)
        {
            let av =
                parse_length_percentage(a).and_then(|l| l.to_pt(fs, root_fs, Some(container_w)));
            let bv =
                parse_length_percentage(b).and_then(|l| l.to_pt(fs, root_fs, Some(container_w)));
            return match (av, bv) {
                (Some(x), Some(y)) => Some(x.min(y)),
                (Some(x), None) | (None, Some(x)) => Some(x),
                _ => None,
            };
        }
        return parse_length_percentage(min_s)
            .and_then(|l| l.to_pt(fs, root_fs, Some(container_w)));
    }
    parse_length_percentage(&lower).and_then(|l| l.to_pt(fs, root_fs, Some(container_w)))
}

pub(super) fn parse_non_repeated_track(
    raw: &str,
    fs: f32,
    root_fs: f32,
) -> taffy::TrackSizingFunction {
    use taffy::style_helpers::{auto, flex, fr, length, minmax, percent, zero};

    let parse_fr = |s: &str| -> f32 {
        s.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map_or(1.0, |v| v.clamp(0.01, 1000.0))
    };
    let parse_pct = |s: &str| -> f32 {
        s.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map_or(1.0, |v| (v / 100.0).clamp(0.0, 10.0))
    };
    let t = raw.trim();
    if let Some(inner) = t.strip_prefix("minmax(").and_then(|s| s.strip_suffix(')'))
        && let Some((min_s, max_s)) = split_top_level_two_args(inner)
    {
        let min_fn = if min_s == "0" || min_s.starts_with("min(") {
            zero()
        } else if let Some(lp) = parse_length_percentage(min_s) {
            if let Some(pt) = lp.to_pt(fs, root_fs, None) {
                length(pt.clamp(0.0, MAX_TAFFY_LEN_PT))
            } else {
                zero()
            }
        } else {
            auto()
        };
        let max_fn = if let Some(fr_s) = max_s.strip_suffix("fr") {
            fr(parse_fr(fr_s))
        } else if let Some(pct_s) = max_s.strip_suffix('%') {
            percent(parse_pct(pct_s))
        } else if let Some(pt) =
            parse_length_percentage(max_s).and_then(|l| l.to_pt(fs, root_fs, None))
        {
            length(pt.clamp(0.0, MAX_TAFFY_LEN_PT))
        } else {
            auto()
        };
        return minmax(min_fn, max_fn);
    }
    if let Some(fr_s) = t.strip_suffix("fr") {
        return flex(parse_fr(fr_s));
    }
    if let Some(pct_s) = t.strip_suffix('%') {
        let p = parse_pct(pct_s);
        return minmax(percent(p), percent(p));
    }
    if let Some(pt) = parse_length_percentage(t).and_then(|l| l.to_pt(fs, root_fs, None)) {
        let clamped = pt.clamp(0.0, MAX_TAFFY_LEN_PT);
        return minmax(length(clamped), length(clamped));
    }
    minmax(auto(), auto())
}

pub(super) use super::types::DecodedImageData as DecodedDataImage;

pub(super) fn decode_data_uri_image(
    src: &str,
    usvg_fontdb: &SvgFontDb,
) -> Option<(DecodedDataImage, f32, f32)> {
    match super::types::decode_image_data_uri(src)? {
        DecodedDataImage::Svg(bytes) => {
            let (iw, ih) = measure_svg_intrinsic_size(&bytes, usvg_fontdb, (180.0, 60.0));
            Some((DecodedDataImage::Svg(bytes), iw, ih))
        }
        DecodedDataImage::Raster(data, format) => {
            let (px_w, px_h) = detect_raster_dimensions(&data, format)?;
            let iw = (px_w as f32 * 0.75).max(1.0);
            let ih = (px_h as f32 * 0.75).max(1.0);
            Some((DecodedDataImage::Raster(data, format), iw, ih))
        }
    }
}
