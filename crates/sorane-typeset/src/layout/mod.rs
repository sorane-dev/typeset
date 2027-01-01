// SPDX-License-Identifier: MIT OR Apache-2.0

//! Fragmentation-first paginator transforming a [`TypesetDocument`] into a [`FragmentTree`].

mod diagnostics;
mod horizontal;
mod impose;
mod table;
mod taffy_bridge;
mod types;
mod vertical;

pub(crate) use diagnostics::{find_page_overflow_rects, vertical_advance};

use std::collections::{BTreeMap, BTreeSet};

use self::types::{DecodedImageData, decode_image_data_uri};

use crate::{
    TypesetDocument, TypesetError,
    box_tree::{BoxId, BoxKind, LayoutBox, LogicalBoxTree},
    counter_style::CounterStyleRegistry,
    css::{
        MarginBoxType,
        values::{ContentItem, LengthPercentage},
    },
    font::FontBundle,
    inline::{
        HorizontalTextPolicy, InlineLayoutOptions, InlineSpan, PaintColor, layout_inline_spans,
        parse_css_paint_color,
    },
    style::{
        BorderStyle, BreakInside, BreakValue, ClearValue, ColumnFill, ColumnSpan, FloatValue,
        FootnoteDisplay, MarginBoxDecorations, OverprintMode, PageMasterSet, PositionValue,
        ProcessingStep, ResolvedPageMaster, RunningFit, TextAlign, TextCombineUpright,
        TextOrientation, VerticalAlign, WritingMode,
    },
};

pub use impose::{BindingSide, ImpositionMode, ImpositionOptions, impose_fragment_tree};
use taffy_bridge::can_delegate_to_taffy;
use types::{
    ActiveContainerAxis, ActiveContainerFrame, ActiveInlineFloat, AnchorText, ContainerChromeSpec,
    CounterState, PreparedFootnote, PreparedPageFloat, RunningElementData, RunningEntry,
    SavedColumnState, SvgFontDb, apply_opacity_to_draw_items, contains_replaced,
    emit_box_drop_shadows, emit_box_inset_shadows, emit_css_background_image_in_box,
    eval_margin_box_spans, make_box_chrome_items, make_box_chrome_items_with_bg, make_rect_item,
    parse_column_rule, parse_css_transform_matrix, push_decorated_run, push_styled_line,
    resolve_horizontal_box_bounds, resolve_target_id, shift_draw_items_xy, shift_draw_items_y,
    split_top_level_commas,
};
pub use types::{
    AnchorTarget, BookStructureReport, ChapterPlanEntry, ConvergenceInfo, DrawItem, FragmentTree,
    GradientStop, HeaderScope, ImageFormat, IndexEntry, LayoutDiagnostic, MissingGlyphEntry,
    OutlineEntry, PageFragment, PathCommand, RectPt, SemanticTag, ShortPageWarning, TableCellTag,
    TaggedDrawItem, compress_page_ranges,
};

/// Body-wide vertical composition. Columns flow right-to-left in each band,
/// then top-to-bottom. Keep the physical page margins independent of the grid.
#[derive(Clone, Default)]
struct VerticalGrid {
    count: u8,
    index: u8,
    gap: f32,
    rule: Option<(PaintColor, f32)>,
    line_length: Option<f32>,
    lines: Option<u16>,
    /// Optional overridden start X after a `column-span: all` element on the current page.
    x_start_override: Option<f32>,
    /// Optional per-band block width cap used during `column-fill: balance`.
    max_band_w: Option<f32>,
}

impl VerticalGrid {
    fn new(doc: &TypesetDocument) -> Self {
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
struct ActivePage {
    grid: VerticalGrid,
    page_number: usize,
    display_page_number: usize,
    page_name: Option<String>,
    master: ResolvedPageMaster,
    cursor_y: f32,
    cursor_x: f32,
    vertical_lr: bool,
    island_x: Option<f32>,
    island_w: f32,
    island_y: f32,
    col_count: u8,
    col_index: u8,
    col_gap_pt: f32,
    col_rule: Option<(PaintColor, f32)>,
    col_top_y: f32,
    col_max_y: f32,
    col_limit_y: Option<f32>,
    col_used_max_index: u8,
    items: Vec<TaggedDrawItem>,
    running_strings: BTreeMap<String, RunningEntry<String>>,
    running_elements: BTreeMap<String, RunningEntry<RunningElementData>>,
    page_counters: BTreeMap<String, Vec<i32>>,
    footnotes: Vec<PreparedFootnote>,
    footnote_area_h: f32,
    bottom_floats: Vec<PreparedPageFloat>,
    bottom_float_h: f32,
    inline_floats: Vec<ActiveInlineFloat>,
    sidenote_next_y_left: f32,
    sidenote_next_y_right: f32,
    sidenote_top_next_right_x: f32,
    sidenote_top_next_left_x: f32,
    baseline_grid_pt: Option<f32>,
    has_content: bool,
}

impl ActivePage {
    fn page_content_x(&self) -> f32 {
        self.master.margin_pt.left
    }

    fn page_content_w(&self) -> f32 {
        (self.master.size.width_pt - self.master.margin_pt.left - self.master.margin_pt.right)
            .max(72.0)
    }

    fn content_x(&self) -> f32 {
        if self.col_count > 1 {
            self.page_content_x() + f32::from(self.col_index) * (self.content_w() + self.col_gap_pt)
        } else {
            self.page_content_x()
        }
    }

    fn content_y(&self) -> f32 {
        self.master.margin_pt.top
    }

    fn content_w(&self) -> f32 {
        if self.col_count > 1 {
            let n = f32::from(self.col_count);
            ((self.page_content_w() - self.col_gap_pt * (n - 1.0)) / n).max(48.0)
        } else {
            self.page_content_w()
        }
    }

    fn content_h(&self) -> f32 {
        (self.master.size.height_pt - self.master.margin_pt.top - self.master.margin_pt.bottom)
            .max(72.0)
    }

    fn mark_col_progress(&mut self) {
        if self.col_count > 1 {
            self.col_used_max_index = self.col_used_max_index.max(self.col_index);
            self.col_max_y = self.col_max_y.max(self.cursor_y);
        }
    }

    fn emit_column_rules(&mut self) {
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

    fn remaining_h(&self) -> f32 {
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

    fn vertical_start_x(&self) -> f32 {
        if let Some(ov) = self.grid.x_start_override {
            return ov;
        }
        if self.vertical_lr {
            self.master.margin_pt.left
        } else {
            self.master.size.width_pt - self.master.margin_pt.right
        }
    }

    fn vertical_band_started(&self) -> bool {
        let start = self.vertical_start_x();
        if self.vertical_lr {
            self.cursor_x > start + 0.001
        } else {
            self.cursor_x + 0.001 < start
        }
    }

    fn advance_vertical_cursor(&mut self, delta: f32) {
        if self.vertical_lr {
            self.cursor_x += delta;
        } else {
            self.cursor_x -= delta;
        }
    }

    fn vertical_col_center_x(&self, pitch: f32) -> f32 {
        if self.vertical_lr {
            self.cursor_x + pitch * 0.5
        } else {
            self.cursor_x - pitch * 0.5
        }
    }

    fn remaining_block_w(&self) -> f32 {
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

    fn band_geometry(&self) -> (u8, f32) {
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

    fn vertical_top(&self) -> f32 {
        self.content_y() + f32::from(self.grid.index) * (self.band_geometry().1 + self.grid.gap)
    }

    fn vertical_inline_h(&self) -> f32 {
        let available = self.band_geometry().1;
        self.grid
            .line_length
            .unwrap_or(available)
            .clamp(24., available.max(24.))
    }

    fn vertical_grid_unit(&self) -> Option<f32> {
        if let Some(n) = self.grid.lines {
            return Some(self.page_content_w() / f32::from(n));
        }
        self.baseline_grid_pt.filter(|p| *p >= 4.0)
    }

    fn grid_pitch(&self, natural: f32) -> f32 {
        if let Some(unit) = self.vertical_grid_unit() {
            return ((natural / unit - 0.0001).ceil().max(1.)) * unit;
        }
        natural
    }
    fn footnote_can_inline(note: &PreparedFootnote, content_w: f32) -> bool {
        if note.lines.len() != 1 {
            return false;
        }
        match note.display {
            FootnoteDisplay::Inline => true,
            FootnoteDisplay::Compact => note.inline_width_pt <= content_w * 0.5,
            FootnoteDisplay::Block => false,
        }
    }

    fn compute_footnote_area_height_with(&self, extras: &[&PreparedFootnote]) -> f32 {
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

    fn push_footnote(&mut self, note: PreparedFootnote) {
        self.footnotes.push(note);
        self.footnote_area_h = self.compute_footnote_area_height_with(&[]);
        self.has_content = true;
    }

    fn finish(mut self) -> CompletedPage {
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

struct CompletedPage {
    fragment: PageFragment,
    master: ResolvedPageMaster,
    running_strings: BTreeMap<String, RunningEntry<String>>,
    running_elements: BTreeMap<String, RunningEntry<RunningElementData>>,
    page_counters: BTreeMap<String, Vec<i32>>,
    is_blank: bool,
}

const MAX_LAYOUT_DEPTH: usize = 64;
const MAX_PAGES: usize = 10_000;

struct Paginator<'a> {
    doc: &'a TypesetDocument,
    tree: &'a LogicalBoxTree,
    next_visible_sibling: Vec<Option<BoxId>>,
    masters: &'a PageMasterSet,
    fonts: &'a FontBundle,
    counter_styles: CounterStyleRegistry,
    usvg_fontdb: SvgFontDb,
    rtl_progression: bool,
    completed: Vec<CompletedPage>,
    current: ActivePage,
    running_strings: BTreeMap<String, String>,
    running_elements: BTreeMap<String, RunningElementData>,
    counter_state: CounterState,
    counter_depth: usize,
    diagnostics: Vec<LayoutDiagnostic>,
    outlines: Vec<OutlineEntry>,
    anchors: BTreeMap<String, AnchorTarget>,
    anchor_pages: &'a BTreeMap<String, usize>,
    anchor_texts: &'a BTreeMap<String, AnchorText>,
    collected_anchor_texts: BTreeMap<String, AnchorText>,
    anchor_counters: &'a AnchorCounterMap,
    collected_anchor_counters: AnchorCounterMap,
    known_index_entries: &'a [IndexEntry],
    collected_index_entries: Vec<IndexEntry>,
    recorded_index_boxes: BTreeSet<BoxId>,
    recorded_index_order: Vec<BoxId>,
    index_anchor_seq: usize,
    known_toc_entries: &'a [types::TocEntry],
    collected_toc_entries: Vec<types::TocEntry>,
    toc_anchor_seq: usize,
    speculative_depth: usize,
    anchor_undo: Vec<(String, Option<AnchorTarget>)>,
    anchor_text_undo: Vec<(String, Option<AnchorText>)>,
    anchor_counter_undo: Vec<(String, Option<CounterSnapshot>)>,
    prev_total_pages: usize,
    used_forward_refs: bool,
    pending_break: Option<BreakValue>,
    footnote_seq: usize,
    footnote_stream_seqs: BTreeMap<String, usize>,
    deferred_footnotes: Vec<PreparedFootnote>,
    deferred_top_floats: Vec<PreparedPageFloat>,
    deferred_bottom_floats: Vec<PreparedPageFloat>,
    active_frames: Vec<ActiveContainerFrame>,
    prepress_stack: Vec<(OverprintMode, Option<ProcessingStep>)>,
    baseline_grid_pt: Option<f32>,
    active_line_snap: crate::style::LineSnap,
    active_vertical_grid: Option<VerticalGrid>,
    right_inset_pt: f32,
    probing_avoid: bool,
    // A table or code block following a heading at the top of a fresh page.
    fragment_after_heading: Option<BoxId>,
    layout_depth: usize,
    pub(in crate::layout) inline_collect_depth: usize,
    pub(in crate::layout) quote_depth: usize,
    pub(in crate::layout) shaping: std::cell::RefCell<crate::font::ShapingSession<'a>>,
}

type CounterSnapshot = BTreeMap<String, Vec<i32>>;
type AnchorCounterMap = BTreeMap<String, CounterSnapshot>;

#[derive(Clone)]
struct PaginatorSnapshot {
    completed_len: usize,
    current: ActivePage,
    running_strings: BTreeMap<String, String>,
    running_elements: BTreeMap<String, RunningElementData>,
    counter_state: CounterState,
    counter_depth: usize,
    diagnostics_len: usize,
    outlines_len: usize,
    anchor_undo_len: usize,
    anchor_text_undo_len: usize,
    anchor_counter_undo_len: usize,
    collected_index_entries_len: usize,
    recorded_index_order_len: usize,
    index_anchor_seq: usize,
    collected_toc_entries_len: usize,
    toc_anchor_seq: usize,
    used_forward_refs: bool,
    pending_break: Option<BreakValue>,
    footnote_seq: usize,
    footnote_stream_seqs: BTreeMap<String, usize>,
    deferred_footnotes: Vec<PreparedFootnote>,
    deferred_top_floats: Vec<PreparedPageFloat>,
    deferred_bottom_floats: Vec<PreparedPageFloat>,
    active_frames: Vec<ActiveContainerFrame>,
    prepress_stack: Vec<(OverprintMode, Option<ProcessingStep>)>,
    baseline_grid_pt: Option<f32>,
    active_line_snap: crate::style::LineSnap,
    active_vertical_grid: Option<VerticalGrid>,
    right_inset_pt: f32,
}

impl<'a> Paginator<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        doc: &'a TypesetDocument,
        fonts: &'a FontBundle,
        anchor_pages: &'a BTreeMap<String, usize>,
        anchor_texts: &'a BTreeMap<String, AnchorText>,
        anchor_counters: &'a AnchorCounterMap,
        known_index_entries: &'a [IndexEntry],
        known_toc_entries: &'a [types::TocEntry],
        prev_total_pages: usize,
    ) -> Self {
        let rtl_progression = doc.reading_progression == WritingMode::VerticalRl;
        let vertical_lr = doc.reading_progression == WritingMode::VerticalLr;
        let master = doc.page_masters.resolve(None, 1, false, rtl_progression);
        let cursor_y = master.margin_pt.top;
        let sidenote_top_next_right_x = master.size.width_pt - master.margin_pt.right;
        let sidenote_top_next_left_x = master.margin_pt.left;
        let cursor_x = if vertical_lr {
            sidenote_top_next_left_x
        } else {
            sidenote_top_next_right_x
        };
        let counter_styles = CounterStyleRegistry::from_rules(&doc.stylesheet.counter_styles);
        #[cfg(feature = "svg")]
        let usvg_fontdb = fonts.build_usvg_fontdb();
        #[cfg(not(feature = "svg"))]
        let usvg_fontdb = ();
        let root_style = &doc.box_tree.get(doc.box_tree.root).style;
        let root_baseline_grid = root_style.baseline_grid_pt().or_else(|| {
            (root_style.line_grid() == crate::style::LineGrid::Create).then(|| {
                let fs = root_style.font_size_pt.clamp(6.0, 48.0);
                let lh_mult =
                    types::resolve_line_height_mult(root_style.line_height.as_deref(), fs, 1.5);
                (fs * lh_mult).clamp(4.0, 144.0)
            })
        });
        let root_line_snap = root_style.explicit_line_snap().unwrap_or_else(|| {
            if root_style.baseline_grid_pt().is_some() {
                crate::style::LineSnap::Baseline
            } else {
                crate::style::LineSnap::None
            }
        });
        let mut next_visible_sibling = vec![None; doc.box_tree.boxes.len()];
        for parent in &doc.box_tree.boxes {
            let mut next_vis: Option<BoxId> = None;
            for &cid in parent.children.iter().rev() {
                if let Some(slot) = next_visible_sibling.get_mut(cid.0) {
                    *slot = next_vis;
                }
                let c = doc.box_tree.get(cid);
                let visible = match &c.kind {
                    BoxKind::Text(t) => !t.trim().is_empty(),
                    BoxKind::Footnote | BoxKind::Sidenote => false,
                    _ => true,
                };
                if visible {
                    next_vis = Some(cid);
                }
            }
        }
        Self {
            doc,
            tree: &doc.box_tree,
            next_visible_sibling,
            masters: &doc.page_masters,
            fonts,
            counter_styles,
            usvg_fontdb,
            rtl_progression,
            completed: Vec::new(),
            current: ActivePage {
                page_number: 1,
                display_page_number: 1,
                page_name: None,
                master,
                cursor_y,
                cursor_x,
                vertical_lr,
                island_x: None,
                island_w: 0.0,
                island_y: cursor_y,
                grid: VerticalGrid::new(doc),
                col_count: 1,
                col_index: 0,
                col_gap_pt: 18.0,
                col_rule: None,
                col_top_y: cursor_y,
                col_max_y: cursor_y,
                col_limit_y: None,
                col_used_max_index: 0,
                items: Vec::new(),
                running_strings: BTreeMap::new(),
                running_elements: BTreeMap::new(),
                page_counters: BTreeMap::new(),
                footnotes: Vec::new(),
                footnote_area_h: 0.0,
                bottom_floats: Vec::new(),
                bottom_float_h: 0.0,
                inline_floats: Vec::new(),
                sidenote_next_y_left: cursor_y,
                sidenote_next_y_right: cursor_y,
                sidenote_top_next_right_x,
                sidenote_top_next_left_x,
                baseline_grid_pt: root_baseline_grid,
                has_content: false,
            },
            running_strings: BTreeMap::new(),
            running_elements: BTreeMap::new(),
            counter_state: CounterState::default(),
            counter_depth: 0,
            diagnostics: Vec::new(),
            outlines: Vec::new(),
            anchors: BTreeMap::new(),
            anchor_pages,
            anchor_texts,
            collected_anchor_texts: BTreeMap::new(),
            anchor_counters,
            collected_anchor_counters: BTreeMap::new(),
            known_index_entries,
            collected_index_entries: Vec::new(),
            recorded_index_boxes: BTreeSet::new(),
            recorded_index_order: Vec::new(),
            index_anchor_seq: 0,
            known_toc_entries,
            collected_toc_entries: Vec::new(),
            toc_anchor_seq: 0,
            speculative_depth: 0,
            anchor_undo: Vec::new(),
            anchor_text_undo: Vec::new(),
            anchor_counter_undo: Vec::new(),
            prev_total_pages,
            used_forward_refs: false,
            pending_break: None,
            footnote_seq: 0,
            footnote_stream_seqs: BTreeMap::new(),
            deferred_footnotes: Vec::new(),
            deferred_top_floats: Vec::new(),
            deferred_bottom_floats: Vec::new(),
            active_frames: Vec::new(),
            prepress_stack: Vec::new(),
            baseline_grid_pt: root_baseline_grid,
            active_line_snap: root_line_snap,
            active_vertical_grid: None,
            right_inset_pt: 0.0,
            probing_avoid: false,
            fragment_after_heading: None,
            layout_depth: 0,
            inline_collect_depth: 0,
            quote_depth: 0,
            shaping: std::cell::RefCell::new(fonts.shaping_session()),
        }
    }

    pub(super) fn effective_content_w(&self) -> f32 {
        (self.current.content_w() - self.right_inset_pt).max(48.0)
    }

    /// Resolve effective multi-column count (`2..=6`) from `column-count` and/or `column-width`
    /// per CSS Multi-column Layout Level 1 §3.4. Returns `None` when already inside columns or single-column.
    pub(super) fn resolve_effective_column_count(
        &self,
        style: &crate::style::ComputedStyle,
    ) -> Option<u8> {
        if self.current.col_count > 1 {
            return None;
        }
        let gap = style.column_gap_pt.unwrap_or(18.0).max(0.0);
        let avail_w = self.current.page_content_w();
        let from_width = style
            .column_width_pt()
            .map(|cw| (((avail_w + gap) / (cw + gap)).floor().clamp(1.0, 6.0)) as u8);
        let cols = match (style.column_count, from_width) {
            (Some(cc), Some(fw)) => cc.min(fw),
            (Some(cc), None) => cc,
            (None, Some(fw)) => fw,
            (None, None) => return None,
        };
        (cols >= 2).then_some(cols.min(6))
    }

    fn set_anchor(&mut self, id: String, target: AnchorTarget, overwrite: bool) {
        if !overwrite && self.anchors.contains_key(&id) {
            return;
        }
        let prev = self.anchors.insert(id.clone(), target);
        if self.speculative_depth > 0 {
            self.anchor_undo.push((id, prev));
        }
    }

    fn set_anchor_text(&mut self, id: String, text: AnchorText) {
        if self.collected_anchor_texts.contains_key(&id) {
            return;
        }
        let prev = self.collected_anchor_texts.insert(id.clone(), text);
        if self.speculative_depth > 0 {
            self.anchor_text_undo.push((id, prev));
        }
    }

    fn set_anchor_counters(&mut self, id: String, counters: CounterSnapshot) {
        if self.collected_anchor_counters.contains_key(&id) {
            return;
        }
        let prev = self.collected_anchor_counters.insert(id.clone(), counters);
        if self.speculative_depth > 0 {
            self.anchor_counter_undo.push((id, prev));
        }
    }

    pub(in crate::layout) fn next_footnote_seq(&mut self, stream: Option<&str>) -> usize {
        match stream {
            None => {
                self.footnote_seq += 1;
                self.footnote_seq
            }
            Some(name) => {
                let entry = self
                    .footnote_stream_seqs
                    .entry(name.to_owned())
                    .or_insert(0);
                *entry += 1;
                *entry
            }
        }
    }

    pub(in crate::layout) fn default_footnote_call_label(
        &self,
        stream: Option<&str>,
        seq: usize,
    ) -> String {
        match stream {
            None => format!("[{seq}]"),
            Some(_) => {
                let formatted = self
                    .counter_styles
                    .format_representation(seq as i32, Some("lower-alpha"));
                format!("[{formatted}]")
            }
        }
    }

    pub(in crate::layout) fn default_footnote_marker_label(
        &self,
        stream: Option<&str>,
        seq: usize,
    ) -> String {
        match stream {
            None => format!("{seq}. "),
            Some(_) => {
                let formatted = self
                    .counter_styles
                    .format_representation(seq as i32, Some("lower-alpha"));
                format!("{formatted}. ")
            }
        }
    }

    fn begin_speculative(&mut self) -> PaginatorSnapshot {
        self.speculative_depth += 1;
        PaginatorSnapshot {
            completed_len: self.completed.len(),
            current: self.current.clone(),
            running_strings: self.running_strings.clone(),
            running_elements: self.running_elements.clone(),
            counter_state: self.counter_state.clone(),
            counter_depth: self.counter_depth,
            diagnostics_len: self.diagnostics.len(),
            outlines_len: self.outlines.len(),
            anchor_undo_len: self.anchor_undo.len(),
            anchor_text_undo_len: self.anchor_text_undo.len(),
            anchor_counter_undo_len: self.anchor_counter_undo.len(),
            collected_index_entries_len: self.collected_index_entries.len(),
            recorded_index_order_len: self.recorded_index_order.len(),
            index_anchor_seq: self.index_anchor_seq,
            collected_toc_entries_len: self.collected_toc_entries.len(),
            toc_anchor_seq: self.toc_anchor_seq,
            used_forward_refs: self.used_forward_refs,
            pending_break: self.pending_break,
            footnote_seq: self.footnote_seq,
            footnote_stream_seqs: self.footnote_stream_seqs.clone(),
            deferred_footnotes: self.deferred_footnotes.clone(),
            deferred_top_floats: self.deferred_top_floats.clone(),
            deferred_bottom_floats: self.deferred_bottom_floats.clone(),
            active_frames: self.active_frames.clone(),
            prepress_stack: self.prepress_stack.clone(),
            baseline_grid_pt: self.baseline_grid_pt,
            active_line_snap: self.active_line_snap,
            active_vertical_grid: self.active_vertical_grid.clone(),
            right_inset_pt: self.right_inset_pt,
        }
    }

    fn end_speculative(&mut self) {
        self.speculative_depth = self.speculative_depth.saturating_sub(1);
        if self.speculative_depth == 0 {
            self.anchor_undo.clear();
            self.anchor_text_undo.clear();
            self.anchor_counter_undo.clear();
        }
    }

    fn restore(&mut self, snap: PaginatorSnapshot) {
        self.completed.truncate(snap.completed_len);
        self.current = snap.current;
        self.running_strings = snap.running_strings;
        self.running_elements = snap.running_elements;
        self.counter_state = snap.counter_state;
        self.counter_depth = snap.counter_depth;
        self.diagnostics.truncate(snap.diagnostics_len);
        self.outlines.truncate(snap.outlines_len);
        while self.anchor_undo.len() > snap.anchor_undo_len {
            if let Some((key, prev)) = self.anchor_undo.pop() {
                match prev {
                    Some(v) => {
                        self.anchors.insert(key, v);
                    }
                    None => {
                        self.anchors.remove(&key);
                    }
                }
            }
        }
        while self.anchor_text_undo.len() > snap.anchor_text_undo_len {
            if let Some((key, prev)) = self.anchor_text_undo.pop() {
                match prev {
                    Some(v) => {
                        self.collected_anchor_texts.insert(key, v);
                    }
                    None => {
                        self.collected_anchor_texts.remove(&key);
                    }
                }
            }
        }
        while self.anchor_counter_undo.len() > snap.anchor_counter_undo_len {
            if let Some((key, prev)) = self.anchor_counter_undo.pop() {
                match prev {
                    Some(v) => {
                        self.collected_anchor_counters.insert(key, v);
                    }
                    None => {
                        self.collected_anchor_counters.remove(&key);
                    }
                }
            }
        }
        self.collected_index_entries
            .truncate(snap.collected_index_entries_len);
        while self.recorded_index_order.len() > snap.recorded_index_order_len {
            if let Some(bid) = self.recorded_index_order.pop() {
                self.recorded_index_boxes.remove(&bid);
            }
        }
        self.index_anchor_seq = snap.index_anchor_seq;
        self.collected_toc_entries
            .truncate(snap.collected_toc_entries_len);
        self.toc_anchor_seq = snap.toc_anchor_seq;
        self.used_forward_refs = snap.used_forward_refs;
        self.pending_break = snap.pending_break;
        self.footnote_seq = snap.footnote_seq;
        self.footnote_stream_seqs = snap.footnote_stream_seqs;
        self.deferred_footnotes = snap.deferred_footnotes;
        self.deferred_top_floats = snap.deferred_top_floats;
        self.deferred_bottom_floats = snap.deferred_bottom_floats;
        self.active_frames = snap.active_frames;
        self.prepress_stack = snap.prepress_stack;
        self.baseline_grid_pt = snap.baseline_grid_pt;
        self.active_line_snap = snap.active_line_snap;
        self.active_vertical_grid = snap.active_vertical_grid;
        self.right_inset_pt = snap.right_inset_pt;
    }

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
                        frame.spec.background_image.as_deref(),
                        frame.spec.background_size.as_deref(),
                        frame.spec.background_position.as_deref(),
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
                        frame.spec.background_image.as_deref(),
                        frame.spec.background_size.as_deref(),
                        frame.spec.background_position.as_deref(),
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

    fn close_active_frames_for_break(&mut self) {
        for idx in (0..self.active_frames.len()).rev() {
            let frame = self.active_frames[idx].clone();
            self.emit_container_frame_fragment(&frame, false);
        }
    }

    fn reopen_active_frames_after_break(&mut self) {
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

    fn start_new_page(&mut self, next_page_name: Option<String>, is_blank: bool) {
        if self.completed.len() >= MAX_PAGES {
            return;
        }
        self.close_active_frames_for_break();
        for _ in 0..self.prepress_stack.len() {
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::PrepressPop,
            });
        }

        let next_phys = self.current.page_number + 1;
        let next_disp = self.current.display_page_number + 1;
        let next_master = self.masters.resolve(
            next_page_name.as_deref(),
            next_phys,
            is_blank,
            self.rtl_progression,
        );
        let vertical_lr = self.current.vertical_lr;
        let next_y = next_master.margin_pt.top;
        let next_x = if vertical_lr {
            next_master.margin_pt.left
        } else {
            next_master.size.width_pt - next_master.margin_pt.right
        };

        let seeded_strings = self
            .running_strings
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    RunningEntry {
                        start: Some(v.clone()),
                        first: None,
                        last: None,
                    },
                )
            })
            .collect();
        let seeded_elements = self
            .running_elements
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    RunningEntry {
                        start: Some(v.clone()),
                        first: None,
                        last: None,
                    },
                )
            })
            .collect();
        let sidenote_top_next_right_x = next_master.size.width_pt - next_master.margin_pt.right;
        let sidenote_top_next_left_x = next_master.margin_pt.left;
        let next_grid = self
            .active_vertical_grid
            .clone()
            .map(|mut g| {
                g.index = 0;
                g.x_start_override = None;
                g
            })
            .unwrap_or_else(|| VerticalGrid::new(self.doc));
        let prev = std::mem::replace(
            &mut self.current,
            ActivePage {
                grid: next_grid,
                page_number: next_phys,
                display_page_number: next_disp,
                page_name: next_page_name,
                master: next_master,
                cursor_y: next_y,
                cursor_x: next_x,
                vertical_lr,
                island_x: None,
                island_w: 0.0,
                island_y: next_y,
                col_count: 1,
                col_index: 0,
                col_gap_pt: 18.0,
                col_rule: None,
                col_top_y: next_y,
                col_max_y: next_y,
                col_limit_y: None,
                col_used_max_index: 0,
                items: Vec::new(),
                running_strings: seeded_strings,
                running_elements: seeded_elements,
                page_counters: self.counter_state.snapshot_values(),
                footnotes: Vec::new(),
                footnote_area_h: 0.0,
                bottom_floats: Vec::new(),
                bottom_float_h: 0.0,
                inline_floats: Vec::new(),
                sidenote_next_y_left: next_y,
                sidenote_next_y_right: next_y,
                sidenote_top_next_right_x,
                sidenote_top_next_left_x,
                baseline_grid_pt: self.baseline_grid_pt,
                has_content: false,
            },
        );
        self.completed.push(prev.finish());

        // Drain deferred bottom floats first so they reserve space at the bottom of the fresh page.
        if !self.deferred_bottom_floats.is_empty() {
            let max_bf_h = self.current.content_h() * 0.5;
            let pending = std::mem::take(&mut self.deferred_bottom_floats);
            for fl in pending {
                let extra = fl.height_pt + 6.0;
                if !self.current.bottom_floats.is_empty()
                    && self.current.bottom_float_h + extra > max_bf_h
                {
                    self.deferred_bottom_floats.push(fl);
                } else {
                    self.current.bottom_float_h += extra;
                    self.current.bottom_floats.push(fl);
                    self.current.has_content = true;
                }
            }
        }

        // Place deferred top floats at the top of this fresh page before body flow.
        if !self.deferred_top_floats.is_empty() {
            let max_tf_h = self.current.content_h() * 0.5;
            let mut placed_any = false;
            let pending = std::mem::take(&mut self.deferred_top_floats);
            for mut fl in pending {
                let extra = fl.height_pt + 8.0;
                if placed_any && self.current.cursor_y - self.current.content_y() + extra > max_tf_h
                {
                    self.deferred_top_floats.push(fl);
                } else {
                    shift_draw_items_y(&mut fl.items, self.current.cursor_y);
                    self.current.items.extend(fl.items);
                    self.current.cursor_y += extra;
                    self.current.col_top_y = self.current.cursor_y;
                    self.current.col_max_y = self.current.cursor_y;
                    self.current.has_content = true;
                    placed_any = true;
                }
            }
        }

        // Place deferred footnotes (from `footnote-policy: auto` on prior page) at the bottom of this fresh page.
        if !self.deferred_footnotes.is_empty() {
            let max_fn_h = self.current.content_h() * 0.6;
            let pending = std::mem::take(&mut self.deferred_footnotes);
            for note in pending {
                let next_h = self.current.compute_footnote_area_height_with(&[&note]);
                if !self.current.footnotes.is_empty() && next_h > max_fn_h {
                    self.deferred_footnotes.push(note);
                } else {
                    self.current.push_footnote(note);
                }
            }
        }

        for (overprint, processing_step) in &self.prepress_stack {
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::PrepressPush {
                    overprint: *overprint,
                    processing_step: processing_step.clone(),
                },
            });
        }

        if !self.active_frames.is_empty() {
            self.reopen_active_frames_after_break();
        }
    }

    fn advance_column_or_page(&mut self) {
        if self.current.col_count > 1 && self.current.col_index + 1 < self.current.col_count {
            self.close_active_frames_for_break();
            self.current.col_max_y = self.current.col_max_y.max(self.current.cursor_y);
            self.current.col_index += 1;
            self.current.cursor_y = self.current.col_top_y;
            self.current.inline_floats.clear();
            if !self.active_frames.is_empty() {
                self.reopen_active_frames_after_break();
            }
        } else {
            let col_count = self.current.col_count;
            let col_gap_pt = self.current.col_gap_pt;
            let col_rule = self.current.col_rule.clone();
            let pn = self.current.page_name.clone();
            self.start_new_page(pn, false);
            if col_count > 1 {
                self.current.col_count = col_count;
                self.current.col_gap_pt = col_gap_pt;
                self.current.col_rule = col_rule;
                self.current.col_index = 0;
                self.current.col_used_max_index = 0;
                self.current.col_top_y = self.current.cursor_y;
                self.current.col_max_y = self.current.cursor_y;
            }
        }
    }

    fn apply_break(&mut self, brk: BreakValue, target_page_name: Option<String>) {
        if !brk.forces_page_break() {
            return;
        }
        if self.current.has_content {
            self.start_new_page(target_page_name.clone(), false);
        } else if target_page_name != self.current.page_name {
            let master = self.masters.resolve(
                target_page_name.as_deref(),
                self.current.page_number,
                false,
                self.rtl_progression,
            );
            self.current.page_name = target_page_name.clone();
            self.current.cursor_y = master.margin_pt.top;
            self.current.col_top_y = master.margin_pt.top;
            self.current.col_max_y = master.margin_pt.top;
            self.current.sidenote_next_y_left = master.margin_pt.top;
            self.current.sidenote_next_y_right = master.margin_pt.top;
            self.current.sidenote_top_next_right_x = master.size.width_pt - master.margin_pt.right;
            self.current.sidenote_top_next_left_x = master.margin_pt.left;
            self.current.island_x = None;
            self.current.master = master;
            self.current.cursor_x = self.current.vertical_start_x();
        }
        // CSS Fragmentation 3 §3.1:
        // - `recto` is always an odd page (opening side: `:right` in LTR, `:left` in RTL vertical-rl).
        // - `verso` is always an even page (back side: `:left` in LTR, `:right` in RTL vertical-rl).
        // - `right` / `left` target physical spread sides (`:right` / `:left`).
        let is_odd_page = !self.current.page_number.is_multiple_of(2);
        let is_right_page = if self.rtl_progression {
            !is_odd_page
        } else {
            is_odd_page
        };
        let needs_blank_skip = match brk {
            BreakValue::Right => !is_right_page,
            BreakValue::Left => is_right_page,
            BreakValue::Recto => !is_odd_page,
            BreakValue::Verso => is_odd_page,
            _ => false,
        };
        if needs_blank_skip {
            // Re-resolve the skipped blank page's own master with `is_blank = true` so `@page :blank`
            // governs the blank sheet, while the following target content page starts with `is_blank = false`.
            let blank_master = self.masters.resolve(
                self.current.page_name.as_deref(),
                self.current.page_number,
                true,
                self.rtl_progression,
            );
            self.current.master = blank_master;
            self.start_new_page(target_page_name, false);
        }
    }

    fn flush_pending_break(&mut self) {
        if let Some(brk) = self.pending_break.take() {
            let cur_name = self.current.page_name.clone();
            self.apply_break(brk, cur_name);
        }
    }

    fn switch_page_name(&mut self, next_name: Option<String>) {
        if self.current.page_name == next_name {
            return;
        }
        if self.current.has_content {
            self.start_new_page(next_name, false);
        } else {
            let master = self.masters.resolve(
                next_name.as_deref(),
                self.current.page_number,
                false,
                self.rtl_progression,
            );
            self.current.page_name = next_name;
            self.current.cursor_y = master.margin_pt.top;
            self.current.col_top_y = master.margin_pt.top;
            self.current.col_max_y = master.margin_pt.top;
            self.current.sidenote_next_y_left = master.margin_pt.top;
            self.current.sidenote_next_y_right = master.margin_pt.top;
            self.current.sidenote_top_next_right_x = master.size.width_pt - master.margin_pt.right;
            self.current.sidenote_top_next_left_x = master.margin_pt.left;
            self.current.island_x = None;
            self.current.master = master;
            self.current.cursor_x = self.current.vertical_start_x();
        }
    }

    fn record_anchor(&mut self, b: &LayoutBox) {
        if let Some(ref id) = b.html_id {
            self.set_anchor(
                id.clone(),
                AnchorTarget {
                    page_index: self.current.page_number - 1,
                    display_page_number: self.current.display_page_number,
                    y_pt: self.current.cursor_y,
                },
                false,
            );
            self.capture_anchor_text(b);
            self.set_anchor_counters(id.clone(), self.counter_state.snapshot_values());
        }
    }

    pub(in crate::layout) fn record_index_marker(&mut self, b: &LayoutBox) {
        let Some(nid) = b.dom_node else {
            return;
        };
        let raw_term = self
            .doc
            .dom
            .attr(nid, "data-index-term")
            .or_else(|| self.doc.dom.attr(nid, "data-index"));
        let Some(raw_term) = raw_term else {
            return;
        };
        if !self.recorded_index_boxes.insert(b.id) {
            return;
        }
        self.recorded_index_order.push(b.id);
        let term = if raw_term.trim().is_empty() {
            types::collect_plain_text(self.tree, b.id).trim().to_owned()
        } else {
            raw_term.trim().to_owned()
        };
        if term.is_empty() {
            return;
        }
        let subterm = self
            .doc
            .dom
            .attr(nid, "data-index-sub")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let sort_key = self
            .doc
            .dom
            .attr(nid, "data-index-sort")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| term.to_lowercase());
        let anchor_id = if let Some(ref id) = b.html_id {
            self.set_anchor(
                id.clone(),
                AnchorTarget {
                    page_index: self.current.page_number - 1,
                    display_page_number: self.current.display_page_number,
                    y_pt: self.current.cursor_y,
                },
                false,
            );
            id.clone()
        } else {
            self.index_anchor_seq += 1;
            let id = format!("sorane-idx-{}", self.index_anchor_seq);
            self.set_anchor(
                id.clone(),
                AnchorTarget {
                    page_index: self.current.page_number - 1,
                    display_page_number: self.current.display_page_number,
                    y_pt: self.current.cursor_y,
                },
                true,
            );
            id
        };
        self.collected_index_entries.push(IndexEntry {
            sort_key,
            term,
            subterm,
            page_number: self.current.display_page_number,
            anchor_id,
        });
    }

    fn is_index_container(&self, b: &LayoutBox) -> bool {
        let Some(nid) = b.dom_node else {
            return false;
        };
        self.doc
            .dom
            .attr(nid, "role")
            .is_some_and(|r| r.eq_ignore_ascii_case("doc-index"))
            || self.doc.dom.attr(nid, "data-index-target").is_some()
            || self.doc.dom.has_class(nid, "sorane-index")
    }

    pub(in crate::layout) fn record_toc_heading(
        &mut self,
        b: &LayoutBox,
        level: u8,
        prefix: &str,
        plain_title: &str,
    ) {
        if plain_title.is_empty() || !(1..=6).contains(&level) {
            return;
        }
        if let Some(nid) = b.dom_node {
            if self.doc.dom.has_class(nid, "no-toc") || self.doc.dom.has_class(nid, "cover") {
                return;
            }
            let mut cur = Some(nid);
            let mut depth = 0usize;
            while let Some(id) = cur {
                if depth >= 64 {
                    break;
                }
                depth += 1;
                if let Some(el) = self.doc.dom.element(id) {
                    if let Some(role) = el.attr("role")
                        && (role.eq_ignore_ascii_case("doc-toc")
                            || role.eq_ignore_ascii_case("doc-cover")
                            || role.eq_ignore_ascii_case("doc-colophon"))
                    {
                        return;
                    }
                    if let Some(dt) = el.attr("data-toc")
                        && dt.trim().eq_ignore_ascii_case("false")
                    {
                        return;
                    }
                }
                cur = self.doc.dom.node(id).parent;
            }
        }
        let anchor_id = if let Some(ref existing) = b.html_id {
            existing.clone()
        } else {
            self.toc_anchor_seq += 1;
            let id = format!("sorane-toc-h-{}", self.toc_anchor_seq);
            self.set_anchor(
                id.clone(),
                AnchorTarget {
                    page_index: self.current.page_number - 1,
                    display_page_number: self.current.display_page_number,
                    y_pt: self.current.cursor_y,
                },
                true,
            );
            id
        };
        self.collected_toc_entries.push(types::TocEntry {
            level,
            prefix: prefix.to_owned(),
            title: plain_title.to_owned(),
            anchor_id,
            display_page_number: self.current.display_page_number,
        });
    }

    fn has_descendant_list(&self, root: &LayoutBox) -> bool {
        let mut stack: Vec<BoxId> = root.children.clone();
        let mut visited = 0usize;
        while let Some(cid) = stack.pop() {
            visited += 1;
            if visited > 1024 {
                break;
            }
            let child = self.tree.get(cid);
            if matches!(child.tag.as_deref(), Some("ul" | "ol")) {
                return true;
            }
            stack.extend_from_slice(&child.children);
        }
        false
    }

    fn is_auto_toc_container(&self, b: &LayoutBox) -> bool {
        let Some(nid) = b.dom_node else {
            return false;
        };
        let is_doc_toc = self
            .doc
            .dom
            .attr(nid, "role")
            .is_some_and(|r| r.eq_ignore_ascii_case("doc-toc"));
        if !is_doc_toc {
            return false;
        }
        let has_auto = self
            .doc
            .dom
            .attr(nid, "data-toc-auto")
            .is_some_and(|v| !v.trim().eq_ignore_ascii_case("false"));
        has_auto && !self.has_descendant_list(b)
    }

    fn layout_auto_toc_container(&mut self, b: &LayoutBox, indent_pt: f32) {
        self.used_forward_refs = true;

        // First render any authored children (e.g. `<h1>目次</h1>` or `<h2>Contents</h2>`).
        for &cid in &b.children {
            self.layout_box(cid, indent_pt);
        }

        let max_depth = b
            .dom_node
            .and_then(|nid| self.doc.dom.attr(nid, "data-toc-depth"))
            .and_then(|raw| raw.trim().parse::<u8>().ok())
            .map(|d| d.clamp(1, 6))
            .unwrap_or(2);

        let is_vertical = self.doc.reading_progression.is_vertical();
        let raw_leader = b
            .dom_node
            .and_then(|nid| self.doc.dom.attr(nid, "data-toc-leader"))
            .or_else(|| {
                b.style
                    .custom_properties
                    .get("--sorane-toc-leader")
                    .map(String::as_str)
            });
        let leader_pattern = raw_leader
            .map(|s| {
                let t = s.trim();
                t.strip_prefix('"')
                    .and_then(|u| u.strip_suffix('"'))
                    .or_else(|| t.strip_prefix('\'').and_then(|u| u.strip_suffix('\'')))
                    .unwrap_or(t)
                    .to_owned()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if is_vertical {
                    "・".to_owned()
                } else {
                    ".".to_owned()
                }
            });

        let entries: Vec<types::TocEntry> = self
            .known_toc_entries
            .iter()
            .filter(|e| e.level <= max_depth)
            .cloned()
            .collect();
        if entries.is_empty() {
            return;
        }

        let fs = b.style.font_size_pt.clamp(7.5, 18.0);
        let paint = b
            .style
            .color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or(PaintColor::BLACK);
        let color_rgba = paint.to_rgba_fallback();
        let leader_paint = PaintColor::rgb(120, 120, 120);
        let leader_color = leader_paint.to_rgba_fallback();
        let lh_mult = types::resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.45);
        let h_policy = HorizontalTextPolicy::from(&b.style);
        let v_spacing: crate::vertical::VerticalSpacing = (&b.style).into();

        for entry in entries {
            let extra_indent = f32::from(entry.level.saturating_sub(1)) * fs * 1.2;
            let entry_indent = indent_pt + extra_indent;
            let href = Some(format!("#{}", entry.anchor_id));
            let label = format!("{}{}", entry.prefix, entry.title);
            let page_text = entry.display_page_number.to_string();
            let bold = entry.level == 1;

            if is_vertical {
                let items = vec![
                    crate::vertical::VerticalInlineItem::Text {
                        text: label,
                        font_size_pt: fs,
                        bold,
                        mono: false,
                        font_family: b.style.font_family.clone(),
                        color: color_rgba,
                        orientation: b.style.text_orientation,
                        emphasis: None,
                        href: href.clone(),
                        footnote_call: None,
                        underline: false,
                        line_through: false,
                        inline_bg: None,
                        letter_spacing_pt: b.style.letter_spacing_pt,
                    },
                    crate::vertical::VerticalInlineItem::Leader {
                        pattern: leader_pattern.clone(),
                        font_size_pt: fs,
                        color: leader_color,
                        font_family: b.style.font_family.clone(),
                    },
                    crate::vertical::VerticalInlineItem::Text {
                        text: page_text,
                        font_size_pt: fs,
                        bold,
                        mono: false,
                        font_family: b.style.font_family.clone(),
                        color: color_rgba,
                        orientation: b.style.text_orientation,
                        emphasis: None,
                        href,
                        footnote_call: None,
                        underline: false,
                        line_through: false,
                        inline_bg: None,
                        letter_spacing_pt: 0.0,
                    },
                ];
                let max_h = (self.current.vertical_inline_h() - entry_indent).max(24.0);
                let lines = crate::vertical::layout_vertical_with_spacing(
                    &items,
                    max_h,
                    v_spacing,
                    b.style.hanging_punctuation,
                    lh_mult,
                    crate::vertical::VerticalLayoutOptions::default(),
                    self.fonts,
                );
                self.emit_vertical_lines_paginated(
                    &lines,
                    None,
                    b.style.lang.as_deref(),
                    &SemanticTag::Paragraph,
                    entry_indent,
                );
            } else {
                let spans = vec![
                    InlineSpan {
                        font_family: b.style.font_family.clone(),
                        lang: b.style.lang.clone(),
                        href: href.clone(),
                        ..InlineSpan::plain_paint(label, fs, bold, false, paint.clone())
                    },
                    InlineSpan {
                        font_family: b.style.font_family.clone(),
                        leader_pattern: Some(leader_pattern.clone()),
                        ..InlineSpan::plain_paint(
                            String::new(),
                            fs,
                            false,
                            false,
                            leader_paint.clone(),
                        )
                    },
                    InlineSpan {
                        font_family: b.style.font_family.clone(),
                        href,
                        ..InlineSpan::plain_paint(page_text, fs, bold, false, paint.clone())
                    },
                ];
                let max_w = (self.effective_content_w() - entry_indent).max(48.0);
                let lines = crate::inline::layout_inline_spans_with_policy_session(
                    &spans,
                    max_w,
                    InlineLayoutOptions {
                        align: TextAlign::Left,
                        align_last: crate::style::TextAlignLast::Auto,
                        line_height_override: Some(lh_mult),
                        first_line_indent_pt: 0.0,
                    },
                    h_policy,
                    &mut self.shaping.borrow_mut(),
                );
                self.emit_lines_paginated(
                    &lines,
                    entry_indent,
                    &SemanticTag::Paragraph,
                    1,
                    1,
                    BreakInside::Auto,
                );
            }
        }
    }

    fn layout_index_container(&mut self, b: &LayoutBox, indent_pt: f32) {
        self.used_forward_refs = true;

        // First render any authored children (such as an `<h2>索引</h2>` heading).
        for &cid in &b.children {
            self.layout_box(cid, indent_pt);
        }

        let entries: Vec<IndexEntry> = self.known_index_entries.to_vec();
        if entries.is_empty() {
            return;
        }

        let enter_cols = self.resolve_effective_column_count(&b.style);
        if let Some(cols) = enter_cols {
            self.current.col_count = cols;
            self.current.col_gap_pt = b.style.column_gap_pt.unwrap_or(18.0);
            self.current.col_rule = b.style.column_rule.as_deref().and_then(parse_column_rule);
            self.current.col_index = 0;
            self.current.col_used_max_index = 0;
            self.current.col_top_y = self.current.cursor_y;
            self.current.col_max_y = self.current.cursor_y;
            self.current.col_limit_y = None;
        }

        let group_attr = b
            .dom_node
            .and_then(|nid| self.doc.dom.attr(nid, "data-index-group"))
            .map(|s| s.trim().to_ascii_lowercase());
        let is_ja_lang = b
            .style
            .lang
            .as_deref()
            .is_some_and(|l| l.len() >= 2 && l[..2].eq_ignore_ascii_case("ja"))
            || self
                .doc
                .dom
                .lang()
                .is_some_and(|l| l.len() >= 2 && l[..2].eq_ignore_ascii_case("ja"));
        let has_kana_entries = entries.iter().any(|e| {
            e.sort_key
                .chars()
                .chain(e.term.chars())
                .any(|c| matches!(c, '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30F6}'))
        });
        let use_gojuon = match group_attr.as_deref() {
            Some("none" | "false" | "off") => false,
            Some("gojuon" | "kana" | "ja" | "auto") => true,
            _ => is_ja_lang || has_kana_entries,
        };

        #[derive(Default)]
        struct IndexGroup {
            direct_refs: Vec<(usize, String)>,
            subterms: BTreeMap<String, Vec<(usize, String)>>,
        }

        let mut grouped: BTreeMap<(u8, String, String), IndexGroup> = BTreeMap::new();
        for entry in &entries {
            let (grp_rank, norm_key) = if use_gojuon {
                let (rank, _) = crate::ja::ja_gojuon_group_heading(&entry.sort_key);
                (rank, crate::ja::normalize_ja_gojuon_key(&entry.sort_key))
            } else {
                (0u8, entry.sort_key.clone())
            };
            let group = grouped
                .entry((grp_rank, norm_key, entry.term.clone()))
                .or_default();
            if let Some(ref sub) = entry.subterm {
                group
                    .subterms
                    .entry(sub.clone())
                    .or_default()
                    .push((entry.page_number, entry.anchor_id.clone()));
            } else {
                group
                    .direct_refs
                    .push((entry.page_number, entry.anchor_id.clone()));
            }
        }

        let fs = b.style.font_size_pt.clamp(7.5, 16.0);
        let paint = b
            .style
            .color
            .as_deref()
            .and_then(parse_css_paint_color)
            .unwrap_or(PaintColor::BLACK);
        let link_paint = PaintColor::rgb(26, 86, 160);
        let policy = HorizontalTextPolicy::from(&b.style);

        let build_entry_spans =
            |label: &str, refs: &[(usize, String)], bold_term: bool| -> Vec<InlineSpan> {
                let mut spans = vec![InlineSpan {
                    font_family: b.style.font_family.clone(),
                    lang: b.style.lang.clone(),
                    ..InlineSpan::plain_paint(label.to_owned(), fs, bold_term, false, paint.clone())
                }];
                if !refs.is_empty() {
                    let mut page_anchor: BTreeMap<usize, String> = BTreeMap::new();
                    let mut pages: Vec<usize> = Vec::with_capacity(refs.len());
                    for (pg, anchor) in refs {
                        pages.push(*pg);
                        page_anchor.entry(*pg).or_insert_with(|| anchor.clone());
                    }
                    let ranges = compress_page_ranges(&pages);
                    spans.push(InlineSpan {
                        font_family: b.style.font_family.clone(),
                        ..InlineSpan::plain_paint(", ".to_owned(), fs, false, false, paint.clone())
                    });
                    for (idx, (start, end)) in ranges.into_iter().enumerate() {
                        if idx > 0 {
                            spans.push(InlineSpan {
                                font_family: b.style.font_family.clone(),
                                ..InlineSpan::plain_paint(
                                    ", ".to_owned(),
                                    fs,
                                    false,
                                    false,
                                    paint.clone(),
                                )
                            });
                        }
                        let text = if start == end {
                            format!("{start}")
                        } else {
                            format!("{start}\u{2013}{end}")
                        };
                        let href = page_anchor.get(&start).map(|id| format!("#{id}"));
                        spans.push(InlineSpan {
                            font_family: b.style.font_family.clone(),
                            href,
                            ..InlineSpan::plain_paint(text, fs, false, false, link_paint.clone())
                        });
                    }
                }
                spans
            };

        let mut last_group_rank: Option<u8> = None;
        for ((grp_rank, _sort_key, term), group) in grouped {
            if use_gojuon && last_group_rank != Some(grp_rank) {
                let heading = match grp_rank {
                    0 => "あ",
                    1 => "か",
                    2 => "さ",
                    3 => "た",
                    4 => "な",
                    5 => "は",
                    6 => "ま",
                    7 => "や",
                    8 => "ら",
                    9 => "わ",
                    _ => "英数・記号",
                };
                if last_group_rank.is_some() {
                    self.current.cursor_y += (fs * 0.45).max(3.5);
                }
                let heading_fs = (fs * 1.1).clamp(8.5, 18.0);
                let heading_spans = vec![InlineSpan {
                    font_family: b.style.font_family.clone(),
                    lang: b.style.lang.clone(),
                    ..InlineSpan::plain_paint(
                        heading.to_owned(),
                        heading_fs,
                        true,
                        false,
                        paint.clone(),
                    )
                }];
                let max_w = (self.effective_content_w() - indent_pt).max(48.0);
                let heading_lines = crate::inline::layout_inline_spans_with_policy_session(
                    &heading_spans,
                    max_w,
                    InlineLayoutOptions {
                        align: TextAlign::Left,
                        align_last: crate::style::TextAlignLast::Auto,
                        line_height_override: Some(1.35),
                        first_line_indent_pt: 0.0,
                    },
                    policy,
                    &mut self.shaping.borrow_mut(),
                );
                self.emit_lines_paginated(
                    &heading_lines,
                    indent_pt,
                    &SemanticTag::Heading(3),
                    1,
                    1,
                    BreakInside::Avoid,
                );
                self.current.cursor_y += 1.5;
                last_group_rank = Some(grp_rank);
            }
            let max_w = (self.effective_content_w() - indent_pt).max(48.0);
            let spans = build_entry_spans(&term, &group.direct_refs, false);
            let lines = crate::inline::layout_inline_spans_with_policy_session(
                &spans,
                max_w,
                InlineLayoutOptions {
                    align: TextAlign::Left,
                    align_last: crate::style::TextAlignLast::Auto,
                    line_height_override: Some(1.35),
                    first_line_indent_pt: 0.0,
                },
                policy,
                &mut self.shaping.borrow_mut(),
            );
            self.emit_lines_paginated(
                &lines,
                indent_pt,
                &SemanticTag::Paragraph,
                1,
                1,
                BreakInside::Auto,
            );

            for (subterm, sub_refs) in &group.subterms {
                let sub_indent = indent_pt + 14.0;
                let sub_max_w = (self.effective_content_w() - sub_indent).max(48.0);
                let sub_spans = build_entry_spans(subterm, sub_refs, false);
                let sub_lines = crate::inline::layout_inline_spans_with_policy_session(
                    &sub_spans,
                    sub_max_w,
                    InlineLayoutOptions {
                        align: TextAlign::Left,
                        align_last: crate::style::TextAlignLast::Auto,
                        line_height_override: Some(1.35),
                        first_line_indent_pt: 0.0,
                    },
                    policy,
                    &mut self.shaping.borrow_mut(),
                );
                self.emit_lines_paginated(
                    &sub_lines,
                    sub_indent,
                    &SemanticTag::Paragraph,
                    1,
                    1,
                    BreakInside::Auto,
                );
            }
            self.current.cursor_y += 1.5;
        }

        if enter_cols.is_some() {
            self.current.mark_col_progress();
            self.current.emit_column_rules();
            self.current.cursor_y = self.current.col_max_y.max(self.current.cursor_y);
            self.current.col_count = 1;
            self.current.col_index = 0;
            self.current.col_used_max_index = 0;
            self.current.col_rule = None;
        }
        self.current.mark_col_progress();
    }

    fn capture_anchor_text(&mut self, b: &LayoutBox) {
        let Some(ref id) = b.html_id else {
            return;
        };
        if self.collected_anchor_texts.contains_key(id) {
            return;
        }
        let content = types::collect_plain_text(self.tree, b.id).trim().to_owned();
        let mut before = String::new();
        let mut after = String::new();
        let generated = {
            let mut tmp = Vec::new();
            for &cid in &b.children {
                let child = self.tree.get(cid);
                if let BoxKind::Generated {
                    pseudo,
                    content: cv,
                } = &child.kind
                    && let crate::css::values::ContentValue::Items(items) = cv
                {
                    tmp.push((*pseudo, child.clone(), items.clone()));
                }
            }
            tmp
        };
        for (pseudo, child_box, items) in generated {
            let evaluated =
                self.eval_content_items_text_inner(&child_box, &items, Some(&content), false, None);
            match pseudo {
                crate::css::selector::PseudoElement::Before => before.push_str(&evaluated),
                crate::css::selector::PseudoElement::After => after.push_str(&evaluated),
                _ => {}
            }
        }
        let first_letter = content
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_default();
        self.set_anchor_text(
            id.clone(),
            AnchorText {
                content,
                before,
                after,
                first_letter,
            },
        );
    }

    pub(in crate::layout) fn resolve_target_text(
        &mut self,
        target: &str,
        mode: &str,
        b: &LayoutBox,
        fallback_href: Option<&str>,
    ) -> String {
        self.used_forward_refs = true;
        let Some(id) = resolve_target_id(target, b.dom_node, fallback_href, &self.doc.dom) else {
            return String::new();
        };
        // Read consistently from `anchor_texts` populated by the previous pass so
        // convergence checks verify every emitted `target-text()` matches the final pass.
        self.anchor_texts
            .get(&id)
            .map(|entry| entry.select(mode).to_owned())
            .unwrap_or_default()
    }

    fn update_anchor(&mut self, b: &LayoutBox) {
        if let Some(ref id) = b.html_id {
            self.set_anchor(
                id.clone(),
                AnchorTarget {
                    page_index: self.current.page_number - 1,
                    display_page_number: self.current.display_page_number,
                    y_pt: self.current.cursor_y,
                },
                true,
            );
            for entry in &mut self.collected_index_entries {
                if entry.anchor_id == *id {
                    entry.page_number = self.current.display_page_number;
                }
            }
        }
    }

    pub(in crate::layout) fn enter_box_counters(&mut self, b: &LayoutBox) -> usize {
        let parent_depth = self.counter_depth;
        let self_depth = parent_depth + 1;
        let mut changed = false;
        for op in &b.style.counter_reset {
            if op.name.eq_ignore_ascii_case("page") {
                if op.value >= 1 {
                    self.current.display_page_number = op.value as usize;
                }
            } else {
                self.counter_state.reset(&op.name, op.value, parent_depth);
                changed = true;
            }
        }
        for op in &b.style.counter_set {
            if op.name.eq_ignore_ascii_case("page") {
                if op.value >= 1 {
                    self.current.display_page_number = op.value as usize;
                }
            } else {
                self.counter_state.set(&op.name, op.value, parent_depth);
                changed = true;
            }
        }
        for op in &b.style.counter_increment {
            if !op.name.eq_ignore_ascii_case("page") && !op.name.eq_ignore_ascii_case("pages") {
                self.counter_state
                    .increment(&op.name, op.value, parent_depth);
                changed = true;
            }
        }
        if changed {
            self.current.page_counters = self.counter_state.snapshot_values();
        }
        self.counter_depth = self_depth;
        self_depth
    }

    pub(in crate::layout) fn leave_box_counters(&mut self, self_depth: usize) {
        self.counter_depth = self_depth.saturating_sub(1);
        self.counter_state.leave_depth(self_depth);
    }

    pub(in crate::layout) fn resolve_generated_quote_text(
        &mut self,
        b: &LayoutBox,
        quote_depth: &mut usize,
    ) -> Option<String> {
        let raw = b
            .style
            .custom_properties
            .get("--sorane-content-raw")?
            .clone();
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

    fn eval_content_items_text_inner(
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

    fn is_spread_spanning_box(&self, b: &LayoutBox) -> bool {
        if b.style.spread_span() {
            return true;
        }
        let Some(nid) = b.dom_node else {
            return false;
        };
        if self.doc.dom.has_class(nid, "sorane-spread-figure")
            || self.doc.dom.has_class(nid, "spread")
        {
            return true;
        }
        self.doc.dom.attr(nid, "data-spread-span").is_some_and(|v| {
            let t = v.trim();
            t.eq_ignore_ascii_case("both") || t.eq_ignore_ascii_case("spread")
        })
    }

    fn find_spread_media_and_caption(&self, root: &LayoutBox) -> (Option<BoxId>, Option<String>) {
        let mut media_box = None;
        let mut caption_text = None;
        let mut stack = vec![root.id];
        let mut visited = 0usize;
        while let Some(bid) = stack.pop() {
            visited += 1;
            if visited > 512 {
                break;
            }
            let cur = self.tree.get(bid);
            if media_box.is_none()
                && matches!(
                    cur.kind,
                    BoxKind::Replaced(
                        crate::box_tree::ReplacedKind::Svg { .. }
                            | crate::box_tree::ReplacedKind::Image { .. }
                    )
                )
            {
                media_box = Some(bid);
            }
            if caption_text.is_none() && cur.tag.as_deref() == Some("figcaption") {
                let txt = types::collect_plain_text(self.tree, bid).trim().to_owned();
                if !txt.is_empty() {
                    caption_text = Some(txt);
                }
            }
            for &cid in cur.children.iter().rev() {
                stack.push(cid);
            }
        }
        (media_box, caption_text)
    }

    /// Lay out a figure/image/SVG spanning across two facing pages (verso `2k` + recto `2k+1`)
    /// with exact spine clipping (handling both LTR left-bound and RTL `vertical-rl` right-bound spreads).
    fn layout_spread_spanning_figure(&mut self, b: &LayoutBox) -> bool {
        let (Some(media_bid), caption) = self.find_spread_media_and_caption(b) else {
            return false;
        };
        let media = self.tree.get(media_bid);
        enum SpreadPayload {
            Svg(Vec<u8>, String, f32, f32),
            Raster(Vec<u8>, ImageFormat, String, f32, f32),
        }
        let payload = match &media.kind {
            BoxKind::Replaced(crate::box_tree::ReplacedKind::Svg { xml }) => {
                let bytes = xml.as_bytes().to_vec();
                let (iw, ih) =
                    types::measure_svg_intrinsic_size(&bytes, &self.usvg_fontdb, (600.0, 300.0));
                SpreadPayload::Svg(bytes, String::new(), iw.max(1.0), ih.max(1.0))
            }
            BoxKind::Replaced(crate::box_tree::ReplacedKind::Image { src, alt }) => {
                match decode_image_data_uri(src) {
                    Some(DecodedImageData::Svg(bytes)) => {
                        let (iw, ih) = types::measure_svg_intrinsic_size(
                            &bytes,
                            &self.usvg_fontdb,
                            (600.0, 300.0),
                        );
                        SpreadPayload::Svg(bytes, alt.clone(), iw.max(1.0), ih.max(1.0))
                    }
                    Some(DecodedImageData::Raster(data, format)) => {
                        let (px_w, px_h) =
                            types::detect_raster_dimensions(&data, format).unwrap_or((1200, 600));
                        SpreadPayload::Raster(
                            data,
                            format,
                            alt.clone(),
                            (px_w as f32 * 0.75).max(1.0),
                            (px_h as f32 * 0.75).max(1.0),
                        )
                    }
                    None => return false,
                }
            }
            _ => return false,
        };

        let page_name = b
            .style
            .page
            .clone()
            .or_else(|| self.current.page_name.clone());

        // Start a fresh verso (even-numbered) facing page so the spread occupies pages (2k, 2k+1).
        if self.current.has_content {
            self.start_new_page(page_name.clone(), false);
        }
        if self.current.page_number % 2 == 1 {
            // Current empty page is odd (recto); leave it blank and advance to the next even (verso) page.
            self.start_new_page(page_name.clone(), false);
        }

        let w = self.current.master.size.width_pt.max(72.0);
        let h = self.current.master.size.height_pt.max(72.0);
        let bleed = self.current.master.bleed_pt.max(0.0);
        let is_rtl_book = self.doc.reading_progression == WritingMode::VerticalRl;

        // Fit artwork across the full 2-page spread width (including outer bleeds when enabled).
        let caption_reserve = if caption.is_some() { 26.0 } else { 0.0 };
        let spread_canvas_w = 2.0 * w + 2.0 * bleed;
        let spread_canvas_h = (h + 2.0 * bleed - caption_reserve).max(48.0);
        let (iw, ih) = match &payload {
            SpreadPayload::Svg(_, _, iw, ih) | SpreadPayload::Raster(_, _, _, iw, ih) => (*iw, *ih),
        };
        let scale = (spread_canvas_w / iw).min(spread_canvas_h / ih);
        let draw_w = (iw * scale).max(1.0);
        let draw_h = (ih * scale).max(1.0);
        let spread_x = -bleed + (spread_canvas_w - draw_w) * 0.5;
        let spread_y = -bleed + (spread_canvas_h - draw_h) * 0.5;

        // Helper emitting one half of the spread clipped cleanly at the spine.
        let emit_half = |page: &mut ActivePage, is_left_page: bool, payload: &SpreadPayload| {
            let clip_rect = if is_left_page {
                RectPt {
                    x: -bleed,
                    y: -bleed,
                    w: w + bleed,
                    h: h + 2.0 * bleed,
                }
            } else {
                RectPt {
                    x: 0.0,
                    y: -bleed,
                    w: w + bleed,
                    h: h + 2.0 * bleed,
                }
            };
            let draw_x = if is_left_page { spread_x } else { spread_x - w };
            let img_rect = RectPt {
                x: draw_x,
                y: spread_y,
                w: draw_w,
                h: draw_h,
            };
            page.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::ClipPush {
                    rect: clip_rect,
                    radius_pt: 0.0,
                },
            });
            match payload {
                SpreadPayload::Svg(bytes, alt, _, _) => {
                    page.items.push(TaggedDrawItem {
                        tag: SemanticTag::Figure { alt: alt.clone() },
                        item: DrawItem::Svg {
                            rect: img_rect,
                            svg_bytes: bytes.clone(),
                        },
                    });
                }
                SpreadPayload::Raster(data, format, alt, _, _) => {
                    page.items.push(TaggedDrawItem {
                        tag: SemanticTag::Figure { alt: alt.clone() },
                        item: DrawItem::RasterImage {
                            rect: img_rect,
                            data: data.clone(),
                            format: *format,
                        },
                    });
                }
            }
            page.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::ClipPop,
            });
            page.has_content = true;
        };

        // Page 2k (first physical page of the spread): Left side for LTR, Right side for RTL vertical-rl.
        let first_is_left = !is_rtl_book;
        emit_half(&mut self.current, first_is_left, &payload);

        // Page 2k+1 (facing page of the spread): opposite side of the spine.
        self.start_new_page(page_name, false);
        emit_half(&mut self.current, !first_is_left, &payload);

        if let Some(cap_text) = caption {
            let cap_fs = (b.style.font_size_pt * 0.85).clamp(7.5, 11.0);
            let cap_paint = b
                .style
                .color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(65, 65, 65));
            let cap_spans = vec![InlineSpan {
                font_family: b.style.font_family.clone(),
                ..InlineSpan::plain_paint(cap_text, cap_fs, false, false, cap_paint)
            }];
            let cap_w = self.current.content_w().max(48.0);
            let cap_lines =
                layout_inline_spans(&cap_spans, cap_w, TextAlign::Center, Some(1.3), self.fonts);
            let cap_y =
                (h - self.current.master.margin_pt.bottom.max(18.0)).max(spread_y + draw_h + 6.0);
            let cap_x = self.current.content_x();
            let mut cur_y = cap_y;
            for line in &cap_lines {
                for run in &line.runs {
                    push_decorated_run(
                        &mut self.current.items,
                        run,
                        cap_x,
                        cur_y,
                        &SemanticTag::Paragraph,
                    );
                }
                cur_y += line.line_height_pt;
            }
        }

        // Subsequent content starts cleanly on the next page without creating a stray trailing blank page.
        self.pending_break = Some(BreakValue::Page);
        true
    }

    fn is_heading(&self, id: BoxId) -> bool {
        matches!(
            self.tree.get(id).tag.as_deref(),
            Some("h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        )
    }

    // The heading estimate cannot see the final height of a table or code block.
    // Keep the first pass when any body content fits. Otherwise replay the pair
    // once from a fresh page, including counters, anchors and running strings.
    fn layout_flow_children(&mut self, children: &[BoxId], indent_pt: f32) {
        let mut i = 0;
        while i < children.len() {
            let id = children[i];
            let b = self.tree.get(id);
            if !self.doc.reading_progression.is_vertical()
                && self.current.col_count == 1
                && self.speculative_depth == 0
                && self.pending_break.is_none()
                && b.style.break_after == BreakValue::Avoid
                && self.is_heading(id)
                && let Some(next) = self.next_visible_sibling[id.0]
                && self.tree.get(next).style.break_inside == BreakInside::Avoid
                && [b, self.tree.get(next)].iter().all(|item| {
                    item.style.float == FloatValue::None
                        && item.style.position == PositionValue::Static
                        && !item.style.break_before.forces_page_break()
                        && item.style.page.is_none()
                        && item.style.column_count.is_none()
                })
                && let Some(offset) = children[i + 1..].iter().position(|&cid| cid == next)
            {
                let end = i + offset + 2;
                self.layout_heading_pair(&children[i..end], indent_pt);
                i = end;
            } else {
                self.layout_box(id, indent_pt);
                i += 1;
            }
        }
    }

    #[inline(never)]
    fn layout_heading_pair(&mut self, pair: &[BoxId], indent_pt: f32) {
        let first = self.completed.len();
        let snapshot = self.begin_speculative();
        let fresh = !self.current.has_content;
        self.layout_box(pair[0], indent_pt);
        let at_top = fresh || self.completed.len() != first;
        self.layout_after_heading(&pair[1..], indent_pt, at_top);
        if !at_top
            && let Some(page) = self.completed.get(first)
            && page
                .fragment
                .items
                .iter()
                .skip(snapshot.current.items.len())
                .rev()
                .find(|item| {
                    !matches!(item.tag, SemanticTag::Artifact | SemanticTag::Footnote)
                        && match &item.item {
                            DrawItem::TextRun { text, .. } => !text.trim().is_empty(),
                            DrawItem::RasterImage { .. } | DrawItem::Svg { .. } => true,
                            _ => false,
                        }
                })
                .is_some_and(|item| matches!(item.tag, SemanticTag::Heading(_)))
        {
            self.restore(snapshot);
            self.advance_column_or_page();
            self.layout_box(pair[0], indent_pt);
            self.layout_after_heading(&pair[1..], indent_pt, true);
        }
        self.end_speculative();
    }

    // Only relax the keep for a single code listing with an optional caption.
    // A more complex figure may have an independent keep on each child.
    fn figure_listing(&self, figure: &LayoutBox) -> Option<BoxId> {
        let mut listing = None;
        for &id in &figure.children {
            let child = self.tree.get(id);
            match child.tag.as_deref() {
                Some("pre") if listing.is_none() => listing = Some(id),
                Some("figcaption") => (),
                _ if matches!(&child.kind, BoxKind::Text(s) if s.trim().is_empty()) => (),
                _ => return None,
            }
        }
        listing
    }

    fn layout_after_heading(&mut self, boxes: &[BoxId], indent_pt: f32, fresh: bool) {
        // If the pair cannot fit even here, allow a row or line break instead
        // of spending a whole page on the heading. Never relax nested cards,
        // explicit breaks or the table's header + first row constraint.
        if fresh && let Some(&id) = boxes.last() {
            let b = self.tree.get(id);
            self.fragment_after_heading = match b.tag.as_deref() {
                Some("pre" | "table") => Some(id),
                Some("figure") => self.figure_listing(b),
                _ => None,
            };
        }
        for &id in boxes {
            self.layout_box(id, indent_pt);
        }
        self.fragment_after_heading = None;
    }

    fn layout_box(&mut self, box_id: BoxId, indent_pt: f32) {
        if self.layout_depth >= MAX_LAYOUT_DEPTH || self.completed.len() >= MAX_PAGES {
            return;
        }
        self.layout_depth += 1;
        let b = self.tree.get(box_id);
        self.layout_box_scoped(b, indent_pt);
        self.layout_depth -= 1;
    }

    fn layout_box_scoped(&mut self, b: &LayoutBox, indent_pt: f32) {
        // GCPM `position: running(<ident>)`: capture element content and remove from normal flow.
        if let PositionValue::Running(ref rname) = b.style.position {
            let counter_depth = self.enter_box_counters(b);
            self.capture_running_element(rname, b);
            self.leave_box_counters(counter_depth);
            return;
        }

        // Capture the enclosing named-page scope BEFORE any break-before applies `b.style.page`,
        // so elements with both `break-before: page` and `page: <name>` restore the enclosing
        // page name when exiting instead of leaking `<name>` to all subsequent boxes.
        let prev_page_name = self.current.page_name.clone();
        let changed_page_name = b.style.page.is_some() && b.style.page != prev_page_name;

        // Handle explicit break-before / pending break-after
        if let Some(pending) = self.pending_break.take() {
            let target = b
                .style
                .page
                .clone()
                .or_else(|| self.current.page_name.clone());
            self.apply_break(pending, target);
        }
        if b.style.break_before.forces_page_break() {
            let target = b
                .style
                .page
                .clone()
                .or_else(|| self.current.page_name.clone());
            self.apply_break(b.style.break_before, target);
        }

        // Named page scope switch (when break-before did not already switch to `b.style.page`)
        if changed_page_name && self.current.page_name != b.style.page {
            self.switch_page_name(b.style.page.clone());
        }

        // Enter counters AFTER page breaks / named-page switches so `counter-reset: page N`
        // takes effect on the new page rather than the page preceding the break.
        let counter_depth = self.enter_box_counters(b);
        let target_prepress = (b.style.overprint(), b.style.processing_step());
        let current_prepress = self
            .prepress_stack
            .last()
            .cloned()
            .unwrap_or((OverprintMode::Auto, None));
        let pushed_prepress = target_prepress != current_prepress;
        if pushed_prepress {
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::PrepressPush {
                    overprint: target_prepress.0,
                    processing_step: target_prepress.1.clone(),
                },
            });
            self.prepress_stack.push(target_prepress);
        }
        let prev_baseline_grid = self.baseline_grid_pt;
        let prev_line_snap = self.active_line_snap;
        if let Some(explicit_pitch) = b.style.baseline_grid_pt() {
            self.baseline_grid_pt = Some(explicit_pitch);
            if self.current.baseline_grid_pt.is_none() {
                self.current.baseline_grid_pt = Some(explicit_pitch);
            }
        } else if b.style.line_grid() == crate::style::LineGrid::Create {
            let fs = b.style.font_size_pt.clamp(6.0, 48.0);
            let lh_mult = types::resolve_line_height_mult(b.style.line_height.as_deref(), fs, 1.5);
            let pitch = (fs * lh_mult).clamp(4.0, 144.0);
            self.baseline_grid_pt = Some(pitch);
            if self.current.baseline_grid_pt.is_none() {
                self.current.baseline_grid_pt = Some(pitch);
            }
        }
        if let Some(explicit_snap) = b.style.explicit_line_snap() {
            self.active_line_snap = explicit_snap;
        } else if b.style.baseline_grid_pt().is_some()
            && self.active_line_snap == crate::style::LineSnap::None
        {
            self.active_line_snap = crate::style::LineSnap::Baseline;
        }

        self.layout_box_with_counters(b, indent_pt);

        self.baseline_grid_pt = prev_baseline_grid;
        self.active_line_snap = prev_line_snap;
        if pushed_prepress {
            self.prepress_stack.pop();
            self.current.items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::PrepressPop,
            });
        }
        self.leave_box_counters(counter_depth);

        if changed_page_name {
            self.switch_page_name(prev_page_name);
        }
    }

    pub(super) fn eval_bookmark_label(
        &self,
        b: &LayoutBox,
        raw_expr: &str,
        plain_text: &str,
        prefix: &str,
        suffix: &str,
    ) -> String {
        let mut out = String::new();
        let bytes = raw_expr.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let ch = bytes[i] as char;
            if ch == '"' || ch == '\'' {
                let quote = ch;
                i += 1;
                let mut lit = String::new();
                while i < bytes.len() {
                    let Some(c) = raw_expr[i..].chars().next() else {
                        break;
                    };
                    i += c.len_utf8();
                    if c == '\\' && i < bytes.len() {
                        let Some(esc) = raw_expr[i..].chars().next() else {
                            break;
                        };
                        i += esc.len_utf8();
                        lit.push(esc);
                    } else if c == quote {
                        break;
                    } else {
                        lit.push(c);
                    }
                }
                out.push_str(&lit);
                continue;
            }
            let start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'(' {
                i += 1;
            }
            let ident = raw_expr[start..i].trim().to_ascii_lowercase();
            if i < bytes.len() && bytes[i] == b'(' {
                let open = i;
                let mut depth = 0usize;
                let mut close = None;
                for (off, c) in raw_expr[open..].char_indices() {
                    if c == '(' {
                        depth += 1;
                    } else if c == ')' {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            close = Some(open + off);
                            break;
                        }
                    }
                }
                let Some(end) = close else {
                    break;
                };
                let arg = raw_expr[open + 1..end].trim();
                i = end + 1;
                match ident.as_str() {
                    "content" => match arg.to_ascii_lowercase().as_str() {
                        "" | "text" => out.push_str(plain_text),
                        "before" => out.push_str(prefix),
                        "after" => out.push_str(suffix),
                        "first-letter" => {
                            if let Some(first_ch) = plain_text.chars().next() {
                                out.push(first_ch);
                            }
                        }
                        _ => out.push_str(plain_text),
                    },
                    "attr" => {
                        let attr_name = arg.trim_matches('"').trim_matches('\'');
                        if let Some(nid) = b.dom_node
                            && let Some(val) = self.doc.dom.attr(nid, attr_name)
                        {
                            out.push_str(val);
                        }
                    }
                    _ => {}
                }
            }
        }
        out.trim().to_owned()
    }

    pub(super) fn record_bookmark_if_needed(
        &mut self,
        b: &LayoutBox,
        default_level: Option<u8>,
        plain_title: &str,
        prefix: &str,
        suffix: &str,
        y_pt: f32,
    ) {
        let level = match b.style.bookmark_level() {
            Some(crate::style::BookmarkLevel::None) => return,
            Some(crate::style::BookmarkLevel::Level(lvl)) => lvl,
            None => match default_level {
                Some(lvl) => lvl,
                None => return,
            },
        };
        let title = if let Some(label_expr) = b.style.bookmark_label() {
            self.eval_bookmark_label(b, label_expr, plain_title, prefix, suffix)
        } else {
            format!("{prefix}{plain_title}{suffix}").trim().to_owned()
        };
        if title.is_empty() {
            return;
        }
        let open = b.style.bookmark_state().map(|st| match st {
            crate::style::BookmarkState::Open => true,
            crate::style::BookmarkState::Closed => false,
        });
        self.outlines.push(OutlineEntry {
            level,
            title,
            page_index: self.current.page_number - 1,
            y_pt,
            html_id: b.html_id.clone(),
            open,
        });
    }

    fn layout_box_with_counters(&mut self, b: &LayoutBox, indent_pt: f32) {
        self.record_anchor(b);
        self.record_index_marker(b);
        if matches!(
            b.style.bookmark_level(),
            Some(crate::style::BookmarkLevel::Level(_))
        ) && !matches!(
            b.tag.as_deref(),
            Some("h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        ) {
            let plain = types::collect_plain_text(self.tree, b.id).trim().to_owned();
            let y_pt = if self.doc.reading_progression.is_vertical() {
                self.current.vertical_top()
            } else {
                self.current.cursor_y
            };
            self.record_bookmark_if_needed(b, None, &plain, "", "", y_pt);
        }

        // Handle explicit column break (`break-before: column`, e.g. `<hr class="sorane-columnbreak">`).
        if b.style.break_before == BreakValue::Column {
            if self.doc.reading_progression.is_vertical() {
                self.advance_vertical_column();
            } else if self.current.col_count > 1 {
                self.advance_column_or_page();
            }
            if b.tag.as_deref() == Some("hr") {
                return;
            }
        }

        // Honor CSS `clear: left | right | both` before laying out this box.
        if !self.doc.reading_progression.is_vertical()
            && b.style.clear != ClearValue::None
            && !self.current.inline_floats.is_empty()
        {
            let mut clear_y = self.current.cursor_y;
            for fl in &self.current.inline_floats {
                let matches_side = match b.style.clear {
                    ClearValue::Left => !fl.is_right,
                    ClearValue::Right => fl.is_right,
                    ClearValue::Both => true,
                    ClearValue::None => false,
                };
                if matches_side {
                    clear_y = clear_y.max(fl.bottom_y);
                }
            }
            if clear_y > self.current.cursor_y {
                self.current.cursor_y = clear_y;
            }
            let cy = self.current.cursor_y;
            self.current
                .inline_floats
                .retain(|fl| fl.bottom_y > cy + 0.5);
        }

        // Handle `position: absolute | fixed` out-of-flow placement without disturbing flow cursor.
        if !self.doc.reading_progression.is_vertical()
            && matches!(
                b.style.position,
                PositionValue::Absolute | PositionValue::Fixed
            )
        {
            self.layout_positioned_absolute(b);
            return;
        }

        // Commercial publishing: spread-spanning figures (`-sorane-spread-span: both`,
        // `.sorane-spread-figure`, `.spread`, `data-spread-span="both"`) spanning facing verso + recto pages.
        if self.is_spread_spanning_box(b) && self.layout_spread_spanning_figure(b) {
            return;
        }

        // Handle `float: left | right | inline-start | inline-end` exclusion floats with wraparound.
        if !self.doc.reading_progression.is_vertical()
            && matches!(
                b.style.float,
                FloatValue::Left
                    | FloatValue::Right
                    | FloatValue::InlineStart
                    | FloatValue::InlineEnd
            )
        {
            let is_right = matches!(b.style.float, FloatValue::Right | FloatValue::InlineEnd);
            self.place_inline_float(b, indent_pt, is_right);
            return;
        }

        // Handle page floats (`float: top | bottom | block-start | block-end`).
        if !self.doc.reading_progression.is_vertical()
            && matches!(
                b.style.float,
                FloatValue::Top
                    | FloatValue::BlockStart
                    | FloatValue::Bottom
                    | FloatValue::BlockEnd
            )
        {
            let is_top = matches!(b.style.float, FloatValue::Top | FloatValue::BlockStart);
            let mut fl = self.prepare_page_float(b);
            if is_top {
                let extra = fl.height_pt + 8.0;
                if (!self.current.has_content
                    || self.current.cursor_y <= self.current.content_y() + 1.0)
                    && self.current.remaining_h() >= fl.height_pt
                {
                    shift_draw_items_y(&mut fl.items, self.current.cursor_y);
                    self.current.items.extend(fl.items);
                    self.current.cursor_y += extra;
                    self.current.col_top_y = self.current.cursor_y;
                    self.current.col_max_y = self.current.cursor_y;
                    self.current.has_content = true;
                } else {
                    self.deferred_top_floats.push(fl);
                }
            } else {
                let extra = fl.height_pt + 6.0;
                if self.current.remaining_h() >= extra {
                    self.current.bottom_float_h += extra;
                    self.current.bottom_floats.push(fl);
                    self.current.has_content = true;
                } else {
                    self.deferred_bottom_floats.push(fl);
                }
            }
            return;
        }

        let is_heading = matches!(
            b.tag.as_deref(),
            Some("h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        );
        if !is_heading && !b.style.string_set.is_empty() {
            self.apply_string_set(b, None);
        }

        let rel_shift_start = if !self.doc.reading_progression.is_vertical()
            && b.style.position == PositionValue::Relative
        {
            let fs = b.style.font_size_pt.clamp(6.0, 48.0);
            let cb_w = self.effective_content_w();
            let cb_h = self.current.content_h();
            let dx = b
                .style
                .inset_left
                .and_then(|l| l.to_pt(fs, 12.0, Some(cb_w)))
                .or_else(|| {
                    b.style
                        .inset_right
                        .and_then(|r| r.to_pt(fs, 12.0, Some(cb_w)))
                        .map(|v| -v)
                })
                .unwrap_or(0.0);
            let dy = b
                .style
                .inset_top
                .and_then(|t| t.to_pt(fs, 12.0, Some(cb_h)))
                .or_else(|| {
                    b.style
                        .inset_bottom
                        .and_then(|bt| bt.to_pt(fs, 12.0, Some(cb_h)))
                        .map(|v| -v)
                })
                .unwrap_or(0.0);
            if dx.abs() > 0.01 || dy.abs() > 0.01 {
                Some((self.completed.len(), self.current.items.len(), dx, dy))
            } else {
                None
            }
        } else {
            None
        };

        let should_guard_avoid = b.style.break_inside == BreakInside::Avoid
            && !self.probing_avoid
            && !self.fragment_after_heading.is_some_and(|id| {
                id == b.id || (b.tag.as_deref() == Some("figure") && b.children.contains(&id))
            })
            && self.current.has_content
            && b.style.column_count.is_none()
            && b.style.float == FloatValue::None
            && !matches!(b.tag.as_deref(), Some("html" | "body" | "main" | "article"))
            && b.kind.is_block_level();

        if should_guard_avoid {
            self.layout_box_guarded(b, indent_pt);
        } else {
            self.layout_box_inner(b, indent_pt);
        }

        if let Some((start_page, start_idx, dx, dy)) = rel_shift_start
            && self.completed.len() == start_page
            && start_idx < self.current.items.len()
        {
            shift_draw_items_xy(&mut self.current.items[start_idx..], dx, dy);
        }

        if b.style.break_after.forces_page_break() {
            self.pending_break = Some(b.style.break_after);
        }
    }

    #[inline(never)]
    fn layout_box_guarded(&mut self, b: &LayoutBox, indent_pt: f32) {
        let snap = self.begin_speculative();
        let mut fits = self.try_avoid_fragment(b, indent_pt);
        if !fits {
            self.restore(snap.clone());
            if self.doc.reading_progression.is_vertical() {
                let pn = self.current.page_name.clone();
                self.start_new_page(pn, false);
            } else {
                self.advance_column_or_page();
            }
            fits = self.try_avoid_fragment(b, indent_pt);
            if !fits {
                // A fresh fragment still split the block. Discard the extra break
                // and let its children honor their own break constraints in place.
                self.restore(snap);
            }
        }
        self.end_speculative();
        if !fits {
            self.layout_box_inner(b, indent_pt);
        }
    }

    fn try_avoid_fragment(&mut self, b: &LayoutBox, indent_pt: f32) -> bool {
        let start = (self.current.page_number, self.current.col_index);
        // A successful trial already kept every child together. Defer nested
        // retries until real fragmentation so trials do not multiply by depth.
        self.probing_avoid = true;
        self.layout_box_inner(b, indent_pt);
        self.probing_avoid = false;
        start == (self.current.page_number, self.current.col_index)
    }

    fn layout_box_inner(&mut self, b: &LayoutBox, indent_pt: f32) {
        if self.is_auto_toc_container(b) {
            self.layout_auto_toc_container(b, indent_pt);
            return;
        }

        if self.doc.reading_progression.is_vertical() {
            self.layout_vertical_box(b, indent_pt);
            return;
        }

        // Handle `column-span: all` inside an active multi-column context.
        let saved_cols_for_span =
            if self.current.col_count > 1 && b.style.column_span == ColumnSpan::All {
                let saved = (
                    self.current.col_count,
                    self.current.col_gap_pt,
                    self.current.col_rule.clone(),
                );
                self.current.emit_column_rules();
                self.current.cursor_y = self.current.col_max_y.max(self.current.cursor_y);
                self.current.col_count = 1;
                self.current.col_index = 0;
                self.current.col_used_max_index = 0;
                self.current.col_rule = None;
                Some(saved)
            } else {
                None
            };

        if self.is_index_container(b) {
            self.layout_index_container(b, indent_pt);
            self.restore_columns_after_span(saved_cols_for_span);
            return;
        }

        if matches!(b.kind, BoxKind::FlexContainer | BoxKind::GridContainer)
            && can_delegate_to_taffy(self.tree, b.id)
        {
            self.layout_taffy_container(b, indent_pt);
            self.restore_columns_after_span(saved_cols_for_span);
            return;
        }

        let tag = b.tag.as_deref().unwrap_or("");
        match &b.kind {
            BoxKind::Replaced(kind) => {
                self.layout_replaced(b, kind, indent_pt);
            }
            BoxKind::Table => {
                self.layout_table(b, indent_pt);
            }
            BoxKind::Sidenote => {
                let seq = self.next_footnote_seq(b.style.footnote_stream.as_deref());
                let anchor_y = self.current.cursor_y;
                if let Some(fallback) = self.place_sidenote(seq, b.id, anchor_y) {
                    if fallback.height_pt <= self.current.remaining_h() {
                        self.current.push_footnote(fallback);
                    } else {
                        self.deferred_footnotes.push(fallback);
                    }
                }
            }
            _ => match tag {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let level = tag[1..].parse::<u8>().unwrap_or(1);
                    self.layout_heading(b, level, indent_pt);
                }
                "pre" => {
                    self.layout_pre_block(b, indent_pt);
                }
                "hr" => {
                    self.layout_hr(b, indent_pt);
                }
                "ul" | "ol" => {
                    let ordered = tag == "ol";
                    let enter_cols = self.resolve_effective_column_count(&b.style);
                    if let Some(cols) = enter_cols {
                        self.current.col_count = cols;
                        self.current.col_gap_pt = b.style.column_gap_pt.unwrap_or(18.0);
                        self.current.col_rule =
                            b.style.column_rule.as_deref().and_then(parse_column_rule);
                        self.current.col_index = 0;
                        self.current.col_used_max_index = 0;
                        self.current.col_top_y = self.current.cursor_y;
                        self.current.col_max_y = self.current.cursor_y;
                    }
                    let total_li = b
                        .children
                        .iter()
                        .filter(|&&cid| self.tree.get(cid).tag.as_deref() == Some("li"))
                        .count();
                    let per_col = enter_cols
                        .filter(|&c| total_li >= c as usize)
                        .map(|c| total_li.div_ceil(c as usize));
                    let mut idx = 1usize;
                    let mut col_items = 0usize;
                    for &cid in &b.children {
                        let child = self.tree.get(cid);
                        if child.tag.as_deref() == Some("li") {
                            if let Some(limit) = per_col
                                && col_items >= limit
                                && self.current.col_index + 1 < self.current.col_count
                            {
                                self.current.col_max_y =
                                    self.current.col_max_y.max(self.current.cursor_y);
                                self.current.col_index += 1;
                                self.current.cursor_y = self.current.col_top_y;
                                col_items = 0;
                            }
                            self.layout_list_item(child, ordered, idx, indent_pt);
                            idx += 1;
                            col_items += 1;
                        } else {
                            self.layout_box(cid, indent_pt);
                        }
                    }
                    if enter_cols.is_some() {
                        self.current.col_max_y = self.current.col_max_y.max(self.current.cursor_y);
                        self.current.emit_column_rules();
                        self.current.cursor_y = self.current.col_max_y;
                        self.current.col_count = 1;
                        self.current.col_index = 0;
                        self.current.col_used_max_index = 0;
                        self.current.col_rule = None;
                    }
                    self.current.cursor_y += 4.0;
                    self.current.mark_col_progress();
                }
                "dl" => {
                    for &cid in &b.children {
                        let child = self.tree.get(cid).clone();
                        match child.tag.as_deref() {
                            Some("dt") => {
                                let d = self.enter_box_counters(&child);
                                self.layout_paragraph_box(
                                    &child,
                                    SemanticTag::Paragraph,
                                    indent_pt,
                                    true,
                                    true,
                                );
                                self.leave_box_counters(d);
                            }
                            Some("dd") => {
                                let d = self.enter_box_counters(&child);
                                self.layout_paragraph_box(
                                    &child,
                                    SemanticTag::Paragraph,
                                    indent_pt + 16.0,
                                    false,
                                    false,
                                );
                                self.leave_box_counters(d);
                            }
                            _ => self.layout_box(cid, indent_pt),
                        }
                    }
                }
                "blockquote" => {
                    self.layout_chrome_container(b, indent_pt, true);
                }
                "aside" | "details" => {
                    self.layout_chrome_container(b, indent_pt, false);
                }
                "p" | "dt" | "dd" | "figcaption" | "summary" => {
                    let is_dt = tag == "dt";
                    self.layout_paragraph_box(b, SemanticTag::Paragraph, indent_pt, is_dt, is_dt);
                }
                "li" => {
                    self.layout_list_item(b, false, 1, indent_pt);
                }
                _ => {
                    if matches!(b.kind, BoxKind::AnonymousBlock) {
                        self.layout_paragraph_box(
                            b,
                            SemanticTag::Paragraph,
                            indent_pt,
                            false,
                            false,
                        );
                    } else if matches!(
                        b.kind,
                        BoxKind::Block | BoxKind::FlexContainer | BoxKind::GridContainer
                    ) {
                        // Emit direct inline/text children as a paragraph only if there are no block or replaced children.
                        let has_block_or_replaced = b.children.iter().any(|&cid| {
                            let child = self.tree.get(cid);
                            child.kind.is_block_level() || contains_replaced(self.tree, cid)
                        });
                        if !has_block_or_replaced && !b.children.is_empty() {
                            self.layout_paragraph_box(
                                b,
                                SemanticTag::Paragraph,
                                indent_pt,
                                false,
                                false,
                            );
                        } else {
                            let enter_cols = self.resolve_effective_column_count(&b.style);
                            if let Some(cols) = enter_cols {
                                let gap = b.style.column_gap_pt.unwrap_or(18.0);
                                let rule =
                                    b.style.column_rule.as_deref().and_then(parse_column_rule);
                                if b.style.column_fill == ColumnFill::Balance {
                                    self.layout_balanced_columns(b, cols, gap, rule, indent_pt);
                                    return;
                                }
                                self.current.col_count = cols;
                                self.current.col_gap_pt = gap;
                                self.current.col_rule = rule;
                                self.current.col_index = 0;
                                self.current.col_used_max_index = 0;
                                self.current.col_top_y = self.current.cursor_y;
                                self.current.col_max_y = self.current.cursor_y;
                                self.current.col_limit_y = None;
                            }
                            let has_explicit_box_style = b.style.background_color.is_some()
                                || b.style.background_image.is_some()
                                || b.style.box_shadow().is_some()
                                || b.style.transform().is_some()
                                || b.style.clip_path().is_some()
                                || b.style.mix_blend_mode() != crate::style::BlendMode::Normal
                                || b.style.overflow() != crate::style::Overflow::Visible
                                || b.style.border_radius_pt > 0.0
                                || b.style.border_width.block_start > 0.0
                                || b.style.border_width.block_end > 0.0
                                || b.style.border_width.inline_start > 0.0
                                || b.style.border_width.inline_end > 0.0
                                || b.style.aspect_ratio().is_some();
                            let has_width_constraint = b.style.inline_size
                                != LengthPercentage::Auto
                                || b.style.max_inline_size.is_some();
                            if enter_cols.is_none() && has_explicit_box_style {
                                self.layout_styled_block_container(b, indent_pt);
                            } else if enter_cols.is_none() && has_width_constraint {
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
                                let avail_w = (self.effective_content_w() - indent_pt).max(48.0);
                                let (box_x, box_w) = resolve_horizontal_box_bounds(
                                    &b.style,
                                    self.current.content_x() + indent_pt,
                                    avail_w,
                                );
                                let child_indent =
                                    (box_x - self.current.content_x()).max(indent_pt);
                                let box_right_offset =
                                    (self.current.content_w() - child_indent - box_w).max(0.0);
                                let saved_right = self.right_inset_pt;
                                self.right_inset_pt = saved_right.max(box_right_offset);
                                self.layout_flow_children(&b.children, child_indent);
                                self.right_inset_pt = saved_right;
                                if mb > 0.0 {
                                    self.current.cursor_y += mb;
                                }
                            } else {
                                self.layout_flow_children(&b.children, indent_pt);
                            }
                            if enter_cols.is_some() {
                                self.current.mark_col_progress();
                                self.current.emit_column_rules();
                                self.current.cursor_y =
                                    self.current.col_max_y.max(self.current.cursor_y);
                                self.current.col_count = 1;
                                self.current.col_index = 0;
                                self.current.col_used_max_index = 0;
                                self.current.col_rule = None;
                            }
                        }
                    } else if matches!(b.kind, BoxKind::Text(_)) {
                        self.layout_paragraph_box(
                            b,
                            SemanticTag::Paragraph,
                            indent_pt,
                            false,
                            false,
                        );
                    }
                }
            },
        }

        self.restore_columns_after_span(saved_cols_for_span);
    }

    fn restore_columns_after_span(&mut self, saved: Option<SavedColumnState>) {
        if let Some((col_count, col_gap_pt, col_rule)) = saved {
            self.current.col_count = col_count;
            self.current.col_gap_pt = col_gap_pt;
            self.current.col_rule = col_rule;
            self.current.col_index = 0;
            self.current.col_used_max_index = 0;
            self.current.col_top_y = self.current.cursor_y;
            self.current.col_max_y = self.current.cursor_y;
        }
    }

    /// Lay out a multi-column container with `column-fill: balance` by finding the minimal
    /// column height (via 8-step deterministic binary search on paginator snapshots) where all
    /// children fit within `cols` columns on the current page. Falls back to sequential columns
    /// if the container spans multiple pages.
    fn layout_balanced_columns(
        &mut self,
        b: &LayoutBox,
        cols: u8,
        gap: f32,
        rule: Option<(PaintColor, f32)>,
        indent_pt: f32,
    ) {
        let base_snap = self.begin_speculative();
        let start_pages = self.completed.len();
        let start_y = self.current.cursor_y;

        // First run an unconstrained multi-column pass to see if it fits on one page.
        self.current.col_count = cols;
        self.current.col_gap_pt = gap;
        self.current.col_rule = rule.clone();
        self.current.col_index = 0;
        self.current.col_used_max_index = 0;
        self.current.col_top_y = start_y;
        self.current.col_max_y = start_y;
        self.current.col_limit_y = None;
        for &cid in &b.children {
            self.layout_box(cid, indent_pt);
        }
        let natural_end_y = self.current.col_max_y.max(self.current.cursor_y);
        let fits_one_page = self.completed.len() == start_pages;
        if !fits_one_page || natural_end_y <= start_y + 18.0 {
            self.end_speculative();
            self.current.mark_col_progress();
            self.current.emit_column_rules();
            self.current.cursor_y = natural_end_y;
            self.current.col_count = 1;
            self.current.col_index = 0;
            self.current.col_used_max_index = 0;
            self.current.col_rule = None;
            self.current.col_limit_y = None;
            return;
        }

        // Binary-search the tightest column height ceiling `h` in `[16.0, natural_h]` that keeps
        // all children on the same page within `cols` columns.
        let mut lo = 16.0_f32;
        let mut hi = (natural_end_y - start_y).max(16.0);
        for _ in 0..8 {
            let mid = (lo + hi) * 0.5;
            self.restore(base_snap.clone());
            self.current.col_count = cols;
            self.current.col_gap_pt = gap;
            self.current.col_rule = rule.clone();
            self.current.col_index = 0;
            self.current.col_used_max_index = 0;
            self.current.col_top_y = start_y;
            self.current.col_max_y = start_y;
            self.current.col_limit_y = Some(start_y + mid);
            for &cid in &b.children {
                self.layout_box(cid, indent_pt);
            }
            if self.completed.len() == start_pages {
                hi = mid;
            } else {
                lo = mid;
            }
        }

        // Final commit pass at the converged balanced column ceiling `hi`.
        self.restore(base_snap);
        self.end_speculative();
        self.current.col_count = cols;
        self.current.col_gap_pt = gap;
        self.current.col_rule = rule;
        self.current.col_index = 0;
        self.current.col_used_max_index = 0;
        self.current.col_top_y = start_y;
        self.current.col_max_y = start_y;
        self.current.col_limit_y = Some(start_y + hi + 1.0);
        for &cid in &b.children {
            self.layout_box(cid, indent_pt);
        }
        self.current.mark_col_progress();
        self.current.emit_column_rules();
        self.current.cursor_y = self.current.col_max_y.max(self.current.cursor_y);
        self.current.col_count = 1;
        self.current.col_index = 0;
        self.current.col_used_max_index = 0;
        self.current.col_rule = None;
        self.current.col_limit_y = None;
    }

    /// Place a `float: left | right` box into an offscreen sub-layout, position it at the
    /// column edge starting at `cursor_y`, and record its exclusion zone for text wraparound.
    fn place_inline_float(&mut self, b: &LayoutBox, indent_pt: f32, is_right: bool) {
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
    fn layout_positioned_absolute(&mut self, b: &LayoutBox) {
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
                b.style.background_image.as_deref(),
                b.style.background_size(),
                b.style.background_position(),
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

    fn prepare_page_float(&mut self, b: &LayoutBox) -> PreparedPageFloat {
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

    fn finalize(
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

#[allow(clippy::too_many_arguments)]
fn run_single_pass(
    doc: &TypesetDocument,
    fonts: &FontBundle,
    anchor_pages: &BTreeMap<String, usize>,
    anchor_texts: &BTreeMap<String, AnchorText>,
    anchor_counters: &AnchorCounterMap,
    known_index_entries: &[IndexEntry],
    known_toc_entries: &[types::TocEntry],
    prev_total_pages: usize,
) -> (
    FragmentTree,
    bool,
    BTreeMap<String, AnchorText>,
    AnchorCounterMap,
    Vec<types::TocEntry>,
) {
    let mut paginator = Paginator::new(
        doc,
        fonts,
        anchor_pages,
        anchor_texts,
        anchor_counters,
        known_index_entries,
        known_toc_entries,
        prev_total_pages,
    );
    let root_id = doc.box_tree.root;
    let root_box = doc.box_tree.get(root_id).clone();
    let root_children = root_box.children.clone();
    if root_children.is_empty() {
        paginator.layout_box(root_id, 0.0);
    } else {
        let root_counter_depth = paginator.enter_box_counters(&root_box);
        paginator.layout_flow_children(&root_children, 0.0);
        paginator.leave_box_counters(root_counter_depth);
    }
    paginator.finalize()
}

/// Paginate a [`TypesetDocument`] into a horizontal [`FragmentTree`] with multi-pass convergence.
pub fn paginate_document(
    doc: &TypesetDocument,
    fonts: &FontBundle,
) -> Result<FragmentTree, TypesetError> {
    if fonts.is_empty() {
        return Err(TypesetError::NoFontsLoaded);
    }
    const MAX_PASSES: usize = 5;
    let mut anchor_pages: BTreeMap<String, usize> = BTreeMap::new();
    let mut anchor_texts: BTreeMap<String, AnchorText> = BTreeMap::new();
    let mut anchor_counters: AnchorCounterMap = BTreeMap::new();
    let mut known_index_entries: Vec<IndexEntry> = Vec::new();
    let mut known_toc_entries: Vec<types::TocEntry> = Vec::new();
    let mut prev_total_pages = 0usize;
    let mut final_tree: Option<FragmentTree> = None;
    let mut passes_run = 0usize;
    let mut converged = false;

    for pass in 1..=MAX_PASSES {
        passes_run = pass;
        let (tree, used_forward_refs, next_anchor_texts, next_anchor_counters, next_toc_entries) =
            run_single_pass(
                doc,
                fonts,
                &anchor_pages,
                &anchor_texts,
                &anchor_counters,
                &known_index_entries,
                &known_toc_entries,
                prev_total_pages,
            );
        let next_total_pages = tree.pages.len();
        let next_anchor_pages: BTreeMap<String, usize> = tree
            .anchors
            .iter()
            .map(|(k, v)| (k.clone(), v.display_page_number))
            .collect();

        if !used_forward_refs
            || (pass >= 2
                && next_total_pages == prev_total_pages
                && next_anchor_pages == anchor_pages
                && next_anchor_texts == anchor_texts
                && next_anchor_counters == anchor_counters
                && tree.index_entries == known_index_entries
                && next_toc_entries == known_toc_entries)
        {
            converged = true;
            final_tree = Some(tree);
            break;
        }
        anchor_pages = next_anchor_pages;
        anchor_texts = next_anchor_texts;
        anchor_counters = next_anchor_counters;
        known_index_entries = tree.index_entries.clone();
        known_toc_entries = next_toc_entries;
        prev_total_pages = next_total_pages;
        final_tree = Some(tree);
    }

    let Some(mut tree) = final_tree else {
        return Err(TypesetError::PdfEncode(
            "pagination produced no layout tree".to_owned(),
        ));
    };
    tree.convergence = ConvergenceInfo {
        passes: passes_run,
        converged,
    };
    diagnostics::inspect(&mut tree, fonts);
    Ok(tree)
}

fn scale_vertical_items_font_size(items: &mut [crate::vertical::VerticalInlineItem], scale: f32) {
    use crate::vertical::VerticalInlineItem;
    for item in items {
        match item {
            VerticalInlineItem::Text {
                font_size_pt,
                letter_spacing_pt,
                ..
            }
            | VerticalInlineItem::StyledText {
                font_size_pt,
                letter_spacing_pt,
                ..
            } => {
                *font_size_pt = (*font_size_pt * scale).max(4.0);
                *letter_spacing_pt *= scale;
            }
            VerticalInlineItem::TateChuYoko { font_size_pt, .. }
            | VerticalInlineItem::StyledTateChuYoko { font_size_pt, .. } => {
                *font_size_pt = (*font_size_pt * scale).max(4.0);
            }
            VerticalInlineItem::PrepressWrapped { inner, .. }
            | VerticalInlineItem::VariationWrapped { inner, .. }
            | VerticalInlineItem::DecorationWrapped { inner, .. } => {
                scale_vertical_items_font_size(std::slice::from_mut(inner.as_mut()), scale);
            }
            _ => {}
        }
    }
}
