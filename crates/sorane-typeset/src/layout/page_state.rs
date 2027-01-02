// SPDX-License-Identifier: MIT OR Apache-2.0

//! Per-page pagination state ([`VerticalGrid`], [`ActivePage`], [`CompletedPage`]) and
//! speculative rollback snapshots ([`PaginatorSnapshot`]).

use std::collections::BTreeMap;

use crate::{
    TypesetDocument,
    inline::{PaintColor, parse_css_paint_color},
    style::{BreakValue, FootnoteDisplay, OverprintMode, ProcessingStep, ResolvedPageMaster},
};

use super::types::{
    ActiveContainerFrame, ActiveInlineFloat, CounterState, DrawItem, PageFragment,
    PreparedFootnote, PreparedPageFloat, RunningElementData, RunningEntry, SemanticTag,
    TaggedDrawItem, parse_column_rule, push_decorated_run, shift_draw_items_y,
};

/// Body-wide vertical composition. Columns flow right-to-left in each band,
/// then top-to-bottom. Keep the physical page margins independent of the grid.
#[derive(Clone, Default)]
pub(super) struct VerticalGrid {
    pub(super) count: u8,
    pub(super) index: u8,
    pub(super) gap: f32,
    pub(super) rule: Option<(PaintColor, f32)>,
    pub(super) line_length: Option<f32>,
    pub(super) lines: Option<u16>,
    /// Optional overridden start X after a `column-span: all` element on the current page.
    pub(super) x_start_override: Option<f32>,
    /// Optional per-band block width cap used during `column-fill: balance`.
    pub(super) max_band_w: Option<f32>,
}

impl VerticalGrid {
    pub(super) fn new(doc: &TypesetDocument) -> Self {
        let root = doc.box_tree.get(doc.box_tree.root);
        // Standalone Markdown puts print columns on `.sorane-document`; standard HTML documents
        // typically declare `column-count` and kihon-hanmen grid properties on `body` or `html`.
        let doc_wrapper = root
            .children
            .iter()
            .map(|&id| doc.box_tree.get(id))
            .find(|b| {
                b.style.column_count.is_some()
                    && b.dom_node
                        .is_some_and(|id| doc.dom.has_class(id, "sorane-document"))
            })
            .map(|b| &b.style);
        let body_style = root
            .children
            .iter()
            .map(|&id| doc.box_tree.get(id))
            .find(|b| b.tag.as_deref() == Some("body"))
            .map(|b| &b.style);
        let primary = doc_wrapper.or(body_style).unwrap_or(&root.style);
        let positive = |key: &str| {
            primary
                .custom_properties
                .get(key)
                .or_else(|| root.style.custom_properties.get(key))
                .and_then(|v| v.trim().parse::<u16>().ok())
                .filter(|n| *n > 0)
        };
        let column_count = primary
            .column_count
            .or(root.style.column_count)
            .unwrap_or(1)
            .clamp(1, 16);
        let column_gap = primary
            .column_gap_pt
            .or(root.style.column_gap_pt)
            .unwrap_or(18.)
            .max(0.);
        let column_rule = primary
            .column_rule
            .as_deref()
            .or(root.style.column_rule.as_deref())
            .and_then(parse_column_rule);
        Self {
            count: column_count,
            index: 0,
            gap: column_gap,
            rule: column_rule,
            line_length: positive("--sorane-characters-per-line")
                .map(|n| f32::from(n) * primary.font_size_pt),
            lines: positive("--sorane-lines-per-column"),
            x_start_override: None,
            max_band_w: None,
        }
    }
}

#[derive(Clone)]
pub(super) struct ActivePage {
    pub(super) grid: VerticalGrid,
    pub(super) page_number: usize,
    pub(super) display_page_number: usize,
    pub(super) page_name: Option<String>,
    pub(super) master: ResolvedPageMaster,
    pub(super) cursor_y: f32,
    pub(super) cursor_x: f32,
    pub(super) vertical_lr: bool,
    pub(super) island_x: Option<f32>,
    pub(super) island_w: f32,
    pub(super) island_y: f32,
    pub(super) col_count: u8,
    pub(super) col_index: u8,
    pub(super) col_gap_pt: f32,
    pub(super) col_rule: Option<(PaintColor, f32)>,
    pub(super) col_top_y: f32,
    pub(super) col_max_y: f32,
    pub(super) col_limit_y: Option<f32>,
    pub(super) col_used_max_index: u8,
    pub(super) items: Vec<TaggedDrawItem>,
    pub(super) running_strings: BTreeMap<String, RunningEntry<String>>,
    pub(super) running_elements: BTreeMap<String, RunningEntry<RunningElementData>>,
    pub(super) page_counters: BTreeMap<String, Vec<i32>>,
    pub(super) footnotes: Vec<PreparedFootnote>,
    pub(super) footnote_area_h: f32,
    pub(super) bottom_floats: Vec<PreparedPageFloat>,
    pub(super) bottom_float_h: f32,
    pub(super) inline_floats: Vec<ActiveInlineFloat>,
    pub(super) sidenote_next_y_left: f32,
    pub(super) sidenote_next_y_right: f32,
    pub(super) sidenote_top_next_right_x: f32,
    pub(super) sidenote_top_next_left_x: f32,
    pub(super) baseline_grid_pt: Option<f32>,
    pub(super) has_content: bool,
}

impl ActivePage {
    pub(super) fn page_content_x(&self) -> f32 {
        self.master.margin_pt.left
    }

    pub(super) fn page_content_w(&self) -> f32 {
        (self.master.size.width_pt - self.master.margin_pt.left - self.master.margin_pt.right)
            .max(72.0)
    }

    pub(super) fn content_x(&self) -> f32 {
        if self.col_count > 1 {
            self.page_content_x() + f32::from(self.col_index) * (self.content_w() + self.col_gap_pt)
        } else {
            self.page_content_x()
        }
    }

    pub(super) fn content_y(&self) -> f32 {
        self.master.margin_pt.top
    }

    pub(super) fn content_w(&self) -> f32 {
        if self.col_count > 1 {
            let n = f32::from(self.col_count);
            ((self.page_content_w() - self.col_gap_pt * (n - 1.0)) / n).max(48.0)
        } else {
            self.page_content_w()
        }
    }

    pub(super) fn content_h(&self) -> f32 {
        (self.master.size.height_pt - self.master.margin_pt.top - self.master.margin_pt.bottom)
            .max(72.0)
    }

    pub(super) fn mark_col_progress(&mut self) {
        if self.col_count > 1 {
            self.col_used_max_index = self.col_used_max_index.max(self.col_index);
            self.col_max_y = self.col_max_y.max(self.cursor_y);
        }
    }

    pub(super) fn emit_column_rules(&mut self) {
        if self.col_count <= 1 || self.col_used_max_index == 0 {
            return;
        }
        let Some((ref color, width_pt)) = self.col_rule else {
            return;
        };
        let bottom_y = self.col_max_y.max(self.cursor_y);
        if bottom_y <= self.col_top_y + 1.0 {
            return;
        }
        let col_w = self.content_w();
        let base_x = self.page_content_x();
        for i in 0..self.col_used_max_index {
            let rule_x = base_x + f32::from(i + 1) * col_w + (f32::from(i) + 0.5) * self.col_gap_pt;
            self.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::Line {
                    x1: rule_x,
                    y1: self.col_top_y,
                    x2: rule_x,
                    y2: bottom_y,
                    color: color.clone(),
                    width_pt,
                },
            });
        }
    }

    pub(super) fn remaining_h(&self) -> f32 {
        let natural_bottom =
            self.content_y() + self.content_h() - self.footnote_area_h - self.bottom_float_h;
        let eff_bottom = self
            .col_limit_y
            .map(|lim| lim.min(natural_bottom))
            .unwrap_or(natural_bottom);
        (eff_bottom - self.cursor_y).max(0.0)
    }

    /// Return `(left_inset_pt, right_inset_pt, nearest_bottom_y)` for any `float: left | right`
    /// exclusion zones overlapping `y`.
    pub(super) fn inline_float_insets_at(&self, y: f32) -> (f32, f32, Option<f32>) {
        let mut left = 0.0_f32;
        let mut right = 0.0_f32;
        let mut nearest_bottom: Option<f32> = None;
        for fl in &self.inline_floats {
            if y < fl.bottom_y - 0.5 && y + 1000.0 > fl.top_y {
                if fl.is_right {
                    right = right.max(fl.width_pt);
                } else {
                    left = left.max(fl.width_pt);
                }
                nearest_bottom = Some(match nearest_bottom {
                    Some(cur) => cur.min(fl.bottom_y),
                    None => fl.bottom_y,
                });
            }
        }
        (left, right, nearest_bottom)
    }

    pub(super) fn vertical_start_x(&self) -> f32 {
        if let Some(ov) = self.grid.x_start_override {
            return ov;
        }
        if self.vertical_lr {
            self.master.margin_pt.left
        } else {
            self.master.size.width_pt - self.master.margin_pt.right
        }
    }

    pub(super) fn vertical_band_started(&self) -> bool {
        let start = self.vertical_start_x();
        if self.vertical_lr {
            self.cursor_x > start + 0.001
        } else {
            self.cursor_x + 0.001 < start
        }
    }

    pub(super) fn advance_vertical_cursor(&mut self, delta: f32) {
        if self.vertical_lr {
            self.cursor_x += delta;
        } else {
            self.cursor_x -= delta;
        }
    }

    pub(super) fn vertical_col_center_x(&self, pitch: f32) -> f32 {
        if self.vertical_lr {
            self.cursor_x + pitch * 0.5
        } else {
            self.cursor_x - pitch * 0.5
        }
    }

    pub(super) fn remaining_block_w(&self) -> f32 {
        let page_rem = if self.vertical_lr {
            (self.master.size.width_pt - self.master.margin_pt.right - self.cursor_x).max(0.0)
        } else {
            (self.cursor_x - self.page_content_x()).max(0.0)
        };
        if let Some(limit) = self.grid.max_band_w {
            let start = self.vertical_start_x();
            let used = if self.vertical_lr {
                (self.cursor_x - start).max(0.0)
            } else {
                (start - self.cursor_x).max(0.0)
            };
            page_rem.min((limit - used).max(0.0))
        } else {
            page_rem
        }
    }

    pub(super) fn band_geometry(&self) -> (u8, f32) {
        let height = (self.content_h() - self.footnote_area_h - self.bottom_float_h).max(48.);
        let count = self
            .grid
            .count
            .min(((height + self.grid.gap) / (48. + self.grid.gap)).floor() as u8)
            .max(1);
        (
            count,
            (height - f32::from(count - 1) * self.grid.gap) / f32::from(count),
        )
    }

    pub(super) fn vertical_top(&self) -> f32 {
        self.content_y() + f32::from(self.grid.index) * (self.band_geometry().1 + self.grid.gap)
    }

    pub(super) fn vertical_inline_h(&self) -> f32 {
        let available = self.band_geometry().1;
        self.grid
            .line_length
            .unwrap_or(available)
            .clamp(24., available.max(24.))
    }

    pub(super) fn vertical_grid_unit(&self) -> Option<f32> {
        if let Some(n) = self.grid.lines {
            return Some(self.page_content_w() / f32::from(n));
        }
        self.baseline_grid_pt.filter(|p| *p >= 4.0)
    }

    pub(super) fn grid_pitch(&self, natural: f32) -> f32 {
        if let Some(unit) = self.vertical_grid_unit() {
            return ((natural / unit - 0.0001).ceil().max(1.)) * unit;
        }
        natural
    }
    pub(super) fn footnote_can_inline(note: &PreparedFootnote, content_w: f32) -> bool {
        if note.lines.len() != 1 {
            return false;
        }
        match note.display {
            FootnoteDisplay::Inline => true,
            FootnoteDisplay::Compact => note.inline_width_pt <= content_w * 0.5,
            FootnoteDisplay::Block => false,
        }
    }

    pub(super) fn compute_footnote_area_height_with(&self, extras: &[&PreparedFootnote]) -> f32 {
        let total_notes = self.footnotes.len() + extras.len();
        if total_notes == 0 {
            return 0.0;
        }
        let area = self.master.resolved_footnote_area();
        let content_w = self.page_content_w();
        let mut grouped: BTreeMap<Option<String>, Vec<&PreparedFootnote>> = BTreeMap::new();
        for note in &self.footnotes {
            grouped.entry(note.stream.clone()).or_default().push(note);
        }
        for note in extras {
            grouped.entry(note.stream.clone()).or_default().push(note);
        }
        let mut total_h = area.margin_top_pt;
        const INLINE_GAP: f32 = 12.0;
        for (group_idx, (_stream, group_notes)) in grouped.into_iter().enumerate() {
            if group_idx > 0 {
                total_h += 4.0;
            }
            total_h += area.border_top_width_pt + area.padding_top_pt;
            let mut row_x = 0.0_f32;
            let mut row_h = 0.0_f32;
            let mut in_inline_row = false;
            for note in group_notes {
                let can_inline = Self::footnote_can_inline(note, content_w);
                if can_inline {
                    let nw = note.inline_width_pt.min(content_w);
                    let line_h = note.lines.first().map_or(0.0, |l| l.line_height_pt);
                    if in_inline_row && row_x + INLINE_GAP + nw <= content_w {
                        row_x += INLINE_GAP + nw;
                        row_h = row_h.max(line_h);
                    } else {
                        if in_inline_row {
                            total_h += row_h + 2.0;
                        }
                        row_x = nw;
                        row_h = line_h;
                        in_inline_row = true;
                    }
                } else {
                    if in_inline_row {
                        total_h += row_h + 2.0;
                        row_x = 0.0;
                        row_h = 0.0;
                        in_inline_row = false;
                    }
                    total_h += note.height_pt;
                }
            }
            if in_inline_row {
                total_h += row_h + 2.0;
            }
        }
        total_h
    }

    pub(super) fn push_footnote(&mut self, note: PreparedFootnote) {
        self.footnotes.push(note);
        self.footnote_area_h = self.compute_footnote_area_height_with(&[]);
        self.has_content = true;
    }

    pub(super) fn finish(mut self) -> CompletedPage {
        self.emit_column_rules();

        if !self.bottom_floats.is_empty() {
            let mut y =
                self.content_y() + self.content_h() - self.footnote_area_h - self.bottom_float_h
                    + 6.0;
            for mut fl in std::mem::take(&mut self.bottom_floats) {
                shift_draw_items_y(&mut fl.items, y);
                self.items.extend(fl.items);
                y += fl.height_pt + 6.0;
            }
        }

        if !self.footnotes.is_empty() {
            let area = self.master.resolved_footnote_area();
            let content_x = self.page_content_x();
            let content_w = self.page_content_w();
            let area_top_y =
                self.content_y() + self.content_h() - self.footnote_area_h + area.margin_top_pt;
            let rule_color = area
                .border_top_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(136, 136, 136));
            // Group footnotes by stream name: primary (`None`) first, then named streams sorted.
            let mut grouped: BTreeMap<Option<String>, Vec<&PreparedFootnote>> = BTreeMap::new();
            for note in &self.footnotes {
                grouped.entry(note.stream.clone()).or_default().push(note);
            }
            let mut y = area_top_y;
            const INLINE_GAP: f32 = 12.0;
            for (group_idx, (_stream, group_notes)) in grouped.into_iter().enumerate() {
                if group_idx > 0 {
                    y += 4.0;
                }
                if area.border_top_width_pt > 0.0 {
                    let rule_w = if group_idx == 0 {
                        content_w
                    } else {
                        (content_w * 0.45).max(36.0)
                    };
                    self.items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::Line {
                            x1: content_x,
                            y1: y,
                            x2: content_x + rule_w,
                            y2: y,
                            color: rule_color.clone(),
                            width_pt: area.border_top_width_pt,
                        },
                    });
                }
                y += area.border_top_width_pt + area.padding_top_pt;
                let mut row_x = 0.0_f32;
                let mut row_h = 0.0_f32;
                let mut in_inline_row = false;
                for note in group_notes {
                    let can_inline = Self::footnote_can_inline(note, content_w);
                    if can_inline {
                        let nw = note.inline_width_pt.min(content_w);
                        let line = &note.lines[0];
                        let x_origin = if in_inline_row && row_x + INLINE_GAP + nw <= content_w {
                            let xo = content_x + row_x + INLINE_GAP;
                            row_x += INLINE_GAP + nw;
                            row_h = row_h.max(line.line_height_pt);
                            xo
                        } else {
                            if in_inline_row {
                                y += row_h + 2.0;
                            }
                            row_x = nw;
                            row_h = line.line_height_pt;
                            in_inline_row = true;
                            content_x
                        };
                        let baseline_y = y + line.ascent_pt;
                        for run in &line.runs {
                            push_decorated_run(
                                &mut self.items,
                                run,
                                x_origin,
                                baseline_y,
                                &SemanticTag::Footnote,
                            );
                        }
                    } else {
                        if in_inline_row {
                            y += row_h + 2.0;
                            row_x = 0.0;
                            row_h = 0.0;
                            in_inline_row = false;
                        }
                        for line in &note.lines {
                            let baseline_y = y + line.ascent_pt;
                            for run in &line.runs {
                                push_decorated_run(
                                    &mut self.items,
                                    run,
                                    content_x,
                                    baseline_y,
                                    &SemanticTag::Footnote,
                                );
                            }
                            y += line.line_height_pt;
                        }
                        y += 2.0;
                    }
                }
                if in_inline_row {
                    y += row_h + 2.0;
                }
            }
        }
        let frag = PageFragment {
            page_number: self.page_number,
            display_page_number: self.display_page_number,
            page_counter_style: None,
            page_name: self.page_name,
            size: self.master.size,
            margin_pt: self.master.margin_pt,
            bleed_pt: self.master.bleed_pt,
            marks: self.master.marks,
            marks_style: self.master.marks_style,
            fold_marks_x_pt: Vec::new(),
            baseline_grid_pt: self.baseline_grid_pt,
            items: self.items,
        };
        CompletedPage {
            fragment: frag,
            master: self.master,
            running_strings: self.running_strings,
            running_elements: self.running_elements,
            page_counters: self.page_counters,
            is_blank: !self.has_content,
        }
    }
}

pub(super) struct CompletedPage {
    pub(super) fragment: PageFragment,
    pub(super) master: ResolvedPageMaster,
    pub(super) running_strings: BTreeMap<String, RunningEntry<String>>,
    pub(super) running_elements: BTreeMap<String, RunningEntry<RunningElementData>>,
    pub(super) page_counters: BTreeMap<String, Vec<i32>>,
    pub(super) is_blank: bool,
}

#[derive(Clone)]
pub(super) struct PaginatorSnapshot {
    pub(super) completed_len: usize,
    pub(super) current: ActivePage,
    pub(super) running_strings: BTreeMap<String, String>,
    pub(super) running_elements: BTreeMap<String, RunningElementData>,
    pub(super) counter_state: CounterState,
    pub(super) counter_depth: usize,
    pub(super) diagnostics_len: usize,
    pub(super) outlines_len: usize,
    pub(super) anchor_undo_len: usize,
    pub(super) anchor_text_undo_len: usize,
    pub(super) anchor_counter_undo_len: usize,
    pub(super) collected_index_entries_len: usize,
    pub(super) recorded_index_order_len: usize,
    pub(super) index_anchor_seq: usize,
    pub(super) collected_toc_entries_len: usize,
    pub(super) toc_anchor_seq: usize,
    pub(super) used_forward_refs: bool,
    pub(super) pending_break: Option<BreakValue>,
    pub(super) footnote_seq: usize,
    pub(super) footnote_stream_seqs: BTreeMap<String, usize>,
    pub(super) deferred_footnotes: Vec<PreparedFootnote>,
    pub(super) deferred_top_floats: Vec<PreparedPageFloat>,
    pub(super) deferred_bottom_floats: Vec<PreparedPageFloat>,
    pub(super) active_frames: Vec<ActiveContainerFrame>,
    pub(super) prepress_stack: Vec<(OverprintMode, Option<ProcessingStep>)>,
    pub(super) baseline_grid_pt: Option<f32>,
    pub(super) active_line_snap: crate::style::LineSnap,
    pub(super) active_vertical_grid: Option<VerticalGrid>,
    pub(super) right_inset_pt: f32,
}
