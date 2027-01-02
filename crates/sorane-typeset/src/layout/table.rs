// SPDX-License-Identifier: MIT OR Apache-2.0

//! 2D table grid layout with `colspan`/`rowspan`, atomic rowspan bands, and repeating `thead`.

use crate::{
    box_tree::{BoxId, BoxKind, LayoutBox, ReplacedKind, TableSectionKind},
    css::values::parse_length_percentage,
    inline::{
        ColorRgba, InlineLayoutOptions, InlineSpan, PaintColor, ShapedLine, parse_css_paint_color,
    },
    style::{
        BorderCollapse, BorderStyle, BreakInside, CaptionSide, ComputedStyle, LineBreak,
        OverflowWrap, TableLayout, TextAlign, VerticalAlign, Visibility, WritingMode,
    },
};

use super::{
    Paginator,
    types::{
        DecodedImageData, DrawItem, HeaderScope, MeasuredTableSection, PlacedTableCell,
        RawTableCell, RectPt, SemanticTag, TableCellFlowItem, TableCellTag, TaggedDrawItem,
        collect_plain_text, compute_row_groups, decode_image_data_uri, detect_raster_dimensions,
        measure_svg_intrinsic_size, push_styled_line,
    },
};

const MAX_TABLE_COLS_HINT: usize = 256;

#[derive(Clone, Copy)]
pub(super) struct TableBand {
    pub(super) table: BoxId,
    pub(super) first_row: usize,
    pub(super) repeated: bool,
    pub(super) is_footer: bool,
    pub(super) draw_top_rule: bool,
    pub(super) draw_bottom_rule: bool,
}

#[derive(Clone)]
pub(super) struct TableStyleParams {
    pub(super) layout: TableLayout,
    pub(super) h_gap: f32,
    pub(super) v_gap: f32,
    pub(super) table_border: Option<(PaintColor, f32)>,
}

impl TableStyleParams {
    pub(super) fn from_style(style: &ComputedStyle) -> Self {
        let collapse = style.border_collapse() == BorderCollapse::Collapse;
        let (h_gap, v_gap) = if collapse {
            (0.0, 0.0)
        } else {
            style.border_spacing_pt()
        };
        let bw = style
            .border_width
            .block_start
            .max(style.border_width.block_end)
            .max(style.border_width.inline_start)
            .max(style.border_width.inline_end);
        let table_border = (bw > 0.0).then(|| {
            let bc = style
                .border_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .unwrap_or_else(|| PaintColor::rgb(190, 198, 210));
            (bc, bw)
        });
        Self {
            layout: style.table_layout(),
            h_gap,
            v_gap,
            table_border,
        }
    }
}

fn resolve_cell_padding_pt(style: &ComputedStyle, default_pad: f32) -> (f32, f32, f32, f32) {
    let fs = style.font_size_pt.clamp(6.0, 48.0);
    let pt = style
        .padding
        .block_start
        .to_pt(fs, 12.0, None)
        .unwrap_or(0.0)
        .max(0.0);
    let pb = style
        .padding
        .block_end
        .to_pt(fs, 12.0, None)
        .unwrap_or(0.0)
        .max(0.0);
    let pl = style
        .padding
        .inline_start
        .to_pt(fs, 12.0, None)
        .unwrap_or(0.0)
        .max(0.0);
    let pr = style
        .padding
        .inline_end
        .to_pt(fs, 12.0, None)
        .unwrap_or(0.0)
        .max(0.0);
    if pt > 0.0 || pb > 0.0 || pl > 0.0 || pr > 0.0 {
        (pt, pr, pb, pl)
    } else {
        (default_pad, default_pad, default_pad, default_pad)
    }
}

fn scale_cell_media(
    intrinsic_w: f32,
    intrinsic_h: f32,
    style: &ComputedStyle,
    max_w: f32,
) -> (f32, f32) {
    let fs = style.font_size_pt.clamp(6.0, 48.0);
    let max_h = 180.0_f32;
    let base_w = style
        .inline_size
        .to_pt(fs, 12.0, Some(max_w))
        .unwrap_or(intrinsic_w)
        .max(1.0);
    let base_h = style
        .block_size
        .to_pt(fs, 12.0, Some(max_h))
        .unwrap_or_else(|| {
            if intrinsic_w > 0.0 {
                intrinsic_h * (base_w / intrinsic_w)
            } else {
                intrinsic_h
            }
        })
        .max(1.0);
    let scale = (max_w / base_w).min(max_h / base_h).min(1.0);
    ((base_w * scale).max(4.0), (base_h * scale).max(4.0))
}

fn push_box_explicit_borders(
    out: &mut Vec<TaggedDrawItem>,
    style: &ComputedStyle,
    rect: RectPt,
    edges: [bool; 4],
) {
    let RectPt { x, y, w, h } = rect;
    let [draw_top, draw_right, draw_bottom, draw_left] = edges;
    let sides = [
        (
            draw_top,
            "top",
            style.border_width.block_start,
            x,
            y,
            x + w,
            y,
        ),
        (
            draw_right,
            "right",
            style.border_width.inline_end,
            x + w,
            y,
            x + w,
            y + h,
        ),
        (
            draw_bottom,
            "bottom",
            style.border_width.block_end,
            x,
            y + h,
            x + w,
            y + h,
        ),
        (
            draw_left,
            "left",
            style.border_width.inline_start,
            x,
            y,
            x,
            y + h,
        ),
    ];
    for (enabled, side, width_pt, x1, y1, x2, y2) in sides {
        if !enabled || width_pt <= 0.0 {
            continue;
        }
        let bs = style.side_border_style(side);
        if bs == BorderStyle::None {
            continue;
        }
        let color = style
            .side_border_color(side)
            .and_then(parse_css_paint_color)
            .unwrap_or_else(|| PaintColor::rgb(190, 198, 210));
        let mut line_items = Vec::new();
        push_styled_line(&mut line_items, x1, y1, x2, y2, &color, width_pt, bs);
        for item in line_items {
            out.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item,
            });
        }
    }
}

/// Extracted table children separated into captions, column width hints, and row sections.
pub(super) struct CollectedTableParts {
    pub(super) top_captions: Vec<BoxId>,
    pub(super) bottom_captions: Vec<BoxId>,
    pub(super) col_width_hints: Vec<Option<f32>>,
    pub(super) header_rows: Vec<BoxId>,
    pub(super) body_rows: Vec<BoxId>,
    pub(super) footer_rows: Vec<BoxId>,
}

fn parse_col_span_attr(raw: Option<&str>) -> usize {
    raw.and_then(|s| s.trim().parse::<usize>().ok())
        .map(|n| n.clamp(1, MAX_TABLE_COLS_HINT))
        .unwrap_or(1)
}

fn parse_html_width_hint_pt(raw: &str, fs: f32, table_w: f32) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(lp) = parse_length_percentage(trimmed) {
        return lp.to_pt(fs, 12.0, Some(table_w)).filter(|&v| v > 0.0);
    }
    // Bare unitless HTML width attribute (interpreted as CSS px -> 0.75 pt).
    if trimmed.chars().all(|c| c.is_ascii_digit() || c == '.')
        && let Ok(px) = trimmed.parse::<f32>()
        && px.is_finite()
        && px > 0.0
    {
        return Some(px * 0.75);
    }
    None
}

impl Paginator<'_> {
    fn resolve_box_width_hint_pt(&self, b: &LayoutBox, table_w: f32) -> Option<f32> {
        let fs = b.style.font_size_pt.clamp(6.0, 48.0);
        let css_lp = match b.style.writing_mode {
            WritingMode::HorizontalTb => b.style.inline_size,
            _ => b.style.block_size,
        };
        if let Some(pt) = css_lp.to_pt(fs, 12.0, Some(table_w)).filter(|&v| v > 0.0) {
            return Some(pt);
        }
        let raw_attr = b.dom_node.and_then(|id| self.doc.dom.attr(id, "width"))?;
        parse_html_width_hint_pt(raw_attr, fs, table_w)
    }

    pub(super) fn collect_table_parts(&self, b: &LayoutBox, table_w: f32) -> CollectedTableParts {
        let mut parts = CollectedTableParts {
            top_captions: Vec::new(),
            bottom_captions: Vec::new(),
            col_width_hints: Vec::new(),
            header_rows: Vec::new(),
            body_rows: Vec::new(),
            footer_rows: Vec::new(),
        };

        for &sec_id in &b.children {
            let sec = self.tree.get(sec_id);
            let sec_tag = sec.tag.as_deref();
            if sec_tag == Some("caption")
                || sec.style.display == crate::style::Display::TableCaption
            {
                if sec.style.caption_side() == CaptionSide::Bottom {
                    parts.bottom_captions.push(sec_id);
                } else {
                    parts.top_captions.push(sec_id);
                }
                continue;
            }
            if sec_tag == Some("colgroup") {
                let col_children: Vec<BoxId> = sec
                    .children
                    .iter()
                    .copied()
                    .filter(|&cid| self.tree.get(cid).tag.as_deref() == Some("col"))
                    .collect();
                if col_children.is_empty() {
                    let span = parse_col_span_attr(
                        sec.dom_node.and_then(|id| self.doc.dom.attr(id, "span")),
                    );
                    let width = self.resolve_box_width_hint_pt(sec, table_w);
                    for _ in 0..span {
                        if parts.col_width_hints.len() >= MAX_TABLE_COLS_HINT {
                            break;
                        }
                        parts.col_width_hints.push(width);
                    }
                } else {
                    for col_id in col_children {
                        let col = self.tree.get(col_id);
                        let span = parse_col_span_attr(
                            col.dom_node.and_then(|id| self.doc.dom.attr(id, "span")),
                        );
                        let width = self
                            .resolve_box_width_hint_pt(col, table_w)
                            .or_else(|| self.resolve_box_width_hint_pt(sec, table_w));
                        for _ in 0..span {
                            if parts.col_width_hints.len() >= MAX_TABLE_COLS_HINT {
                                break;
                            }
                            parts.col_width_hints.push(width);
                        }
                    }
                }
                continue;
            }
            if sec_tag == Some("col") {
                let span =
                    parse_col_span_attr(sec.dom_node.and_then(|id| self.doc.dom.attr(id, "span")));
                let width = self.resolve_box_width_hint_pt(sec, table_w);
                for _ in 0..span {
                    if parts.col_width_hints.len() >= MAX_TABLE_COLS_HINT {
                        break;
                    }
                    parts.col_width_hints.push(width);
                }
                continue;
            }
            match sec.kind {
                BoxKind::TableSection(TableSectionKind::Header) => {
                    for &tr_id in &sec.children {
                        if matches!(self.tree.get(tr_id).kind, BoxKind::TableRow) {
                            parts.header_rows.push(tr_id);
                        }
                    }
                }
                BoxKind::TableSection(TableSectionKind::Body) => {
                    for &tr_id in &sec.children {
                        if matches!(self.tree.get(tr_id).kind, BoxKind::TableRow) {
                            parts.body_rows.push(tr_id);
                        }
                    }
                }
                BoxKind::TableSection(TableSectionKind::Footer) => {
                    for &tr_id in &sec.children {
                        if matches!(self.tree.get(tr_id).kind, BoxKind::TableRow) {
                            parts.footer_rows.push(tr_id);
                        }
                    }
                }
                BoxKind::TableRow => parts.body_rows.push(sec_id),
                _ => {}
            }
        }
        parts
    }

    pub(super) fn merge_cell_width_hints(
        &self,
        hints: &mut Vec<Option<f32>>,
        sections: &[&[RawTableCell]],
        total_cols: usize,
        table_w: f32,
    ) {
        if hints.len() < total_cols {
            hints.resize(total_cols, None);
        }
        for section in sections {
            for rc in *section {
                if rc.colspan != 1 || rc.col >= total_cols || hints[rc.col].is_some() {
                    continue;
                }
                let cell = self.tree.get(rc.box_id);
                if let Some(w) = self.resolve_box_width_hint_pt(cell, table_w) {
                    hints[rc.col] = Some(w);
                }
            }
        }
    }

    pub(super) fn table_header_scope(&self, cell: &LayoutBox, row_header: bool) -> HeaderScope {
        let scope = cell.dom_node.and_then(|id| self.doc.dom.attr(id, "scope"));
        match scope.map(str::to_ascii_lowercase).as_deref() {
            Some("row" | "rowgroup") => HeaderScope::Row,
            Some("col" | "colgroup") => HeaderScope::Column,
            _ if row_header => HeaderScope::Row,
            _ => HeaderScope::Column,
        }
    }

    pub(super) fn place_table_section_grid(
        &self,
        row_ids: &[BoxId],
        is_header_section: bool,
    ) -> (Vec<RawTableCell>, usize) {
        const MAX_TABLE_COLS: usize = 256;
        const MAX_TABLE_GRID_CELLS: usize = 200_000;
        let row_count = row_ids.len();
        let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); row_count];
        let mut placed = Vec::new();
        let mut max_cols = 1usize;
        let mut total_grid_cells = 0usize;

        'rows: for (r, &tr_id) in row_ids.iter().enumerate() {
            let tr = self.tree.get(tr_id);
            let mut col = 0usize;
            for &cid in &tr.children {
                let cell = self.tree.get(cid);
                let (raw_colspan, raw_rowspan) = match cell.kind {
                    BoxKind::TableCell { colspan, rowspan } => (
                        (colspan as usize).clamp(1, MAX_TABLE_COLS),
                        (rowspan as usize).clamp(1, 1024),
                    ),
                    _ => continue,
                };
                let eff_rowspan = raw_rowspan.min((row_count - r).max(1));
                loop {
                    if col >= MAX_TABLE_COLS {
                        continue 'rows;
                    }
                    let eff_colspan = raw_colspan.min(MAX_TABLE_COLS - col);
                    let slot_free = (r..r + eff_rowspan).all(|rr| {
                        (col..col + eff_colspan)
                            .all(|cc| !occupied[rr].get(cc).copied().unwrap_or(false))
                    });
                    if slot_free {
                        break;
                    }
                    col += 1;
                }
                let colspan = raw_colspan.min(MAX_TABLE_COLS - col);
                let cell_area = eff_rowspan.saturating_mul(colspan);
                if total_grid_cells.saturating_add(cell_area) > MAX_TABLE_GRID_CELLS {
                    break 'rows;
                }
                total_grid_cells += cell_area;
                for occ_row in &mut occupied[r..r + eff_rowspan] {
                    if occ_row.len() < col + colspan {
                        occ_row.resize(col + colspan, false);
                    }
                    for slot in &mut occ_row[col..col + colspan] {
                        *slot = true;
                    }
                }
                max_cols = max_cols.max(col + colspan);
                let is_header = is_header_section || cell.tag.as_deref() == Some("th");
                let header_scope = self.table_header_scope(cell, !is_header_section && col == 0);
                placed.push(RawTableCell {
                    row: r,
                    col,
                    colspan,
                    rowspan: eff_rowspan,
                    is_header,
                    header_scope,
                    box_id: cid,
                });
                col = col.saturating_add(colspan);
            }
        }
        (placed, max_cols)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn compute_table_column_widths(
        &mut self,
        total_cols: usize,
        table_w: f32,
        pad: f32,
        sections: &[&[RawTableCell]],
        col_width_hints: &[Option<f32>],
        table_explicit_fs: bool,
        table_layout: TableLayout,
    ) -> Vec<f32> {
        let max_hint_w = table_w.max(14_400.0);
        if table_layout == TableLayout::Fixed {
            let mut widths = vec![0.0_f32; total_cols];
            let mut fixed_sum = 0.0_f32;
            let mut flex_indices = Vec::new();
            for (i, slot) in widths.iter_mut().enumerate().take(total_cols) {
                if let Some(hint) = col_width_hints
                    .get(i)
                    .copied()
                    .flatten()
                    .filter(|h| h.is_finite())
                {
                    let w = hint.clamp(16.0, max_hint_w);
                    *slot = w;
                    fixed_sum += w;
                } else {
                    flex_indices.push(i);
                }
            }
            if flex_indices.is_empty() {
                if fixed_sum > table_w && fixed_sum > 0.0 {
                    let scale = table_w / fixed_sum;
                    for w in &mut widths {
                        *w *= scale;
                    }
                }
                return widths;
            }
            let min_flex_total = flex_indices.len() as f32 * 16.0;
            let used_fixed = if fixed_sum + min_flex_total > table_w && fixed_sum > 0.0 {
                let target_fixed = (table_w - min_flex_total).max(table_w * 0.2);
                let scale = target_fixed / fixed_sum;
                for (i, slot) in widths.iter_mut().enumerate().take(total_cols) {
                    if col_width_hints.get(i).copied().flatten().is_some() {
                        *slot *= scale;
                    }
                }
                target_fixed
            } else {
                fixed_sum
            };
            let rem_w = (table_w - used_fixed).max(0.0);
            let share = (rem_w / flex_indices.len() as f32).max(16.0);
            for &i in &flex_indices {
                widths[i] = share;
            }
            return widths;
        }

        let mut min_w = vec![32.0_f32; total_cols];
        let mut pref_w = vec![32.0_f32; total_cols];
        let max_single = (table_w * 0.65).max(48.0);

        for section in sections {
            for rc in *section {
                let cell_style = &self.tree.get(rc.box_id).style;
                let (_, pr, _, pl) = resolve_cell_padding_pt(cell_style, pad);
                let h_pad = pl + pr;
                let cell_fs = if table_explicit_fs || cell_style.has_explicit_font_size() {
                    cell_style.font_size_pt.clamp(6.0, 24.0)
                } else {
                    cell_style.font_size_pt.clamp(6.0, 9.0)
                };
                let text = collect_plain_text(self.tree, rc.box_id);
                let trimmed = text.trim();
                let mut natural_w = h_pad + 16.0;
                if !trimmed.is_empty() {
                    let fid = self
                        .fonts
                        .select_font_for_char(
                            trimmed.chars().next().unwrap_or(' '),
                            rc.is_header,
                            false,
                        )
                        .unwrap_or(crate::font::FontId(0));
                    let mut unwrapped = 0.0_f32;
                    let mut shaping = self.shaping.borrow_mut();
                    for ch in trimmed.chars() {
                        let c_fid = self
                            .fonts
                            .select_font_for_char(ch, rc.is_header, false)
                            .unwrap_or(fid);
                        let mut buf = [0u8; 4];
                        let s = ch.encode_utf8(&mut buf);
                        unwrapped += shaping.measure_run_advance_full(
                            c_fid,
                            s,
                            cell_fs,
                            false,
                            &[],
                            &[],
                            None,
                            0.0,
                        );
                        if unwrapped + h_pad + 4.0 >= max_single {
                            break;
                        }
                    }
                    drop(shaping);
                    natural_w = (unwrapped + h_pad + 4.0).min(max_single);
                }

                let span = rc.colspan.max(1);
                let share = natural_w / span as f32;
                let end = (rc.col + span).min(total_cols);
                for w in &mut pref_w[rc.col..end] {
                    *w = w.max(share);
                }
                let is_nowrap = self.tree.get(rc.box_id).style.white_space == "nowrap";
                let min_share = if is_nowrap {
                    (natural_w / span as f32).max(24.0)
                } else {
                    (natural_w.min(48.0) / span as f32).max(24.0)
                };
                for w in &mut min_w[rc.col..end] {
                    *w = w.max(min_share);
                }
            }
        }

        let has_hints = (0..total_cols).any(|i| {
            col_width_hints
                .get(i)
                .copied()
                .flatten()
                .is_some_and(|h| h.is_finite())
        });
        if has_hints {
            let mut widths = vec![0.0_f32; total_cols];
            let mut fixed_sum = 0.0_f32;
            let mut flex_indices = Vec::new();
            for (i, slot) in widths.iter_mut().enumerate().take(total_cols) {
                if let Some(hint) = col_width_hints
                    .get(i)
                    .copied()
                    .flatten()
                    .filter(|h| h.is_finite())
                {
                    let w = hint.clamp(16.0, max_hint_w);
                    *slot = w;
                    fixed_sum += w;
                } else {
                    flex_indices.push(i);
                }
            }
            if flex_indices.is_empty() {
                if fixed_sum > table_w && fixed_sum > 0.0 {
                    let scale = table_w / fixed_sum;
                    for w in &mut widths {
                        *w *= scale;
                    }
                }
                return widths;
            }
            let min_flex_total = flex_indices.len() as f32 * 24.0;
            let used_fixed = if fixed_sum + min_flex_total > table_w && fixed_sum > 0.0 {
                let target_fixed = (table_w - min_flex_total).max(table_w * 0.2);
                let scale = target_fixed / fixed_sum;
                for (i, slot) in widths.iter_mut().enumerate().take(total_cols) {
                    if col_width_hints.get(i).copied().flatten().is_some() {
                        *slot *= scale;
                    }
                }
                target_fixed
            } else {
                fixed_sum
            };
            let rem_w = (table_w - used_fixed).max(min_flex_total.min(table_w));
            let f_pref_sum: f32 = flex_indices.iter().map(|&i| pref_w[i]).sum();
            if f_pref_sum <= rem_w && f_pref_sum > 0.0 {
                let slack = rem_w - f_pref_sum;
                for &i in &flex_indices {
                    widths[i] = pref_w[i] + slack * (pref_w[i] / f_pref_sum);
                }
                return widths;
            }
            let f_min_sum: f32 = flex_indices.iter().map(|&i| min_w[i]).sum();
            if f_min_sum >= rem_w && f_min_sum > 0.0 {
                let scale = rem_w / f_min_sum;
                for &i in &flex_indices {
                    widths[i] = min_w[i] * scale;
                }
                return widths;
            }
            let extra_need: f32 = flex_indices
                .iter()
                .map(|&i| (pref_w[i] - min_w[i]).max(0.0))
                .sum();
            if extra_need <= 0.001 {
                for &i in &flex_indices {
                    widths[i] = min_w[i];
                }
                return widths;
            }
            let avail_extra = rem_w - f_min_sum;
            for &i in &flex_indices {
                widths[i] = min_w[i] + avail_extra * ((pref_w[i] - min_w[i]).max(0.0) / extra_need);
            }
            return widths;
        }

        let sum_pref: f32 = pref_w.iter().sum();
        if sum_pref <= table_w && sum_pref > 0.0 {
            let slack = table_w - sum_pref;
            return pref_w.iter().map(|&p| p + slack * (p / sum_pref)).collect();
        }
        let sum_min: f32 = min_w.iter().sum();
        if sum_min >= table_w && sum_min > 0.0 {
            let scale = table_w / sum_min;
            return min_w.iter().map(|&m| m * scale).collect();
        }
        let extra_need: f32 = pref_w
            .iter()
            .zip(min_w.iter())
            .map(|(p, m)| (p - m).max(0.0))
            .sum();
        if extra_need <= 0.001 {
            return min_w;
        }
        let avail_extra = table_w - sum_min;
        pref_w
            .iter()
            .zip(min_w.iter())
            .map(|(p, m)| m + avail_extra * ((p - m).max(0.0) / extra_need))
            .collect()
    }

    pub(super) fn layout_table_caption_lines(
        &mut self,
        caption_id: BoxId,
        table_w: f32,
    ) -> Vec<ShapedLine> {
        let cap_box = self.tree.get(caption_id);
        let align = match cap_box.style.text_align {
            TextAlign::Start => TextAlign::Center,
            other => other,
        };
        let mut spans = Vec::new();
        self.collect_inline_spans(caption_id, &mut spans, false, false, None, false);
        if spans.is_empty() {
            let text = collect_plain_text(self.tree, caption_id);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Vec::new();
            }
            spans.push(InlineSpan::plain(
                trimmed.to_owned(),
                cap_box.style.font_size_pt.clamp(6.0, 24.0),
                false,
                false,
                ColorRgba::BLACK,
            ));
        }
        crate::inline::layout_inline_spans(&spans, table_w.max(24.0), align, None, self.fonts)
    }

    pub(super) fn emit_table_caption_lines(
        &mut self,
        lines: &[ShapedLine],
        base_x: f32,
        is_top: bool,
        table_id: usize,
    ) {
        if lines.is_empty() {
            return;
        }
        if !is_top {
            self.current.cursor_y += 3.0;
        }
        let tag = SemanticTag::TableCaption { table: table_id };
        for line in lines {
            self.emit_line_at(line, base_x, self.current.cursor_y, &tag);
            self.current.cursor_y += line.line_height_pt;
        }
        if is_top {
            self.current.cursor_y += 3.0;
        }
        self.current.mark_col_progress();
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_table_cell_block(
        &mut self,
        block_id: BoxId,
        is_header: bool,
        cell_explicit_fs: bool,
        available: f32,
        cursor_y: &mut f32,
        items: &mut Vec<TableCellFlowItem>,
    ) {
        let block = self.tree.get(block_id);
        if matches!(&block.kind, BoxKind::Text(t) if t.trim().is_empty()) {
            return;
        }
        match &block.kind {
            BoxKind::Replaced(ReplacedKind::Svg { xml }) => {
                if xml.len() > crate::svg_compat::MAX_SVG_BYTES {
                    return;
                }
                let (iw, ih) = measure_svg_intrinsic_size(
                    xml.as_bytes(),
                    &self.usvg_fontdb,
                    (available.min(72.0), 48.0),
                );
                let (w, h) = scale_cell_media(iw, ih, &block.style, available);
                let x_offset = match block.style.text_align {
                    TextAlign::Center => ((available - w) * 0.5).max(0.0),
                    TextAlign::Right | TextAlign::End => (available - w).max(0.0),
                    _ => 0.0,
                };
                items.push(TableCellFlowItem::Svg {
                    y_offset: *cursor_y,
                    x_offset,
                    w,
                    h,
                    svg_bytes: xml.as_bytes().to_vec(),
                });
                *cursor_y += h + 2.0;
                return;
            }
            BoxKind::Replaced(ReplacedKind::Image { src, .. }) => {
                if let Some(decoded) = decode_image_data_uri(src) {
                    match decoded {
                        DecodedImageData::Svg(svg_bytes) => {
                            let (iw, ih) = measure_svg_intrinsic_size(
                                &svg_bytes,
                                &self.usvg_fontdb,
                                (available.min(72.0), 48.0),
                            );
                            let (w, h) = scale_cell_media(iw, ih, &block.style, available);
                            let x_offset = match block.style.text_align {
                                TextAlign::Center => ((available - w) * 0.5).max(0.0),
                                TextAlign::Right | TextAlign::End => (available - w).max(0.0),
                                _ => 0.0,
                            };
                            items.push(TableCellFlowItem::Svg {
                                y_offset: *cursor_y,
                                x_offset,
                                w,
                                h,
                                svg_bytes,
                            });
                            *cursor_y += h + 2.0;
                        }
                        DecodedImageData::Raster(data, format) => {
                            let (iw, ih) = detect_raster_dimensions(&data, format)
                                .map(|(pw, ph)| (pw as f32 * 0.75, ph as f32 * 0.75))
                                .unwrap_or((available.min(72.0), 48.0));
                            let (w, h) = scale_cell_media(iw, ih, &block.style, available);
                            let x_offset = match block.style.text_align {
                                TextAlign::Center => ((available - w) * 0.5).max(0.0),
                                TextAlign::Right | TextAlign::End => (available - w).max(0.0),
                                _ => 0.0,
                            };
                            items.push(TableCellFlowItem::RasterImage {
                                y_offset: *cursor_y,
                                x_offset,
                                w,
                                h,
                                data,
                                format,
                            });
                            *cursor_y += h + 2.0;
                        }
                    }
                }
                return;
            }
            _ => {}
        }

        let tag = block.tag.as_deref();
        if matches!(tag, Some("ul" | "ol")) {
            let ordered = tag == Some("ol");
            let mut idx = 1usize;
            for &child_id in &block.children {
                let child = self.tree.get(child_id);
                if child.tag.as_deref() != Some("li")
                    && !matches!(child.style.display, crate::style::Display::ListItem)
                {
                    continue;
                }
                let explicit_fs = cell_explicit_fs
                    || block.style.has_explicit_font_size()
                    || child.style.has_explicit_font_size();
                let mut spans = Vec::new();
                let marker_text = if ordered {
                    format!("{idx}. ")
                } else {
                    "• ".to_owned()
                };
                idx += 1;
                let li_fs = if explicit_fs {
                    child.style.font_size_pt.clamp(6.0, 48.0)
                } else {
                    child.style.font_size_pt.clamp(6.0, 9.0)
                };
                let paint = child
                    .style
                    .color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or(PaintColor::BLACK);
                spans.push(InlineSpan::plain_paint(
                    marker_text,
                    li_fs,
                    is_header,
                    false,
                    paint,
                ));
                self.collect_inline_spans(child_id, &mut spans, is_header, false, None, false);
                if !explicit_fs {
                    for s in &mut spans {
                        s.font_size_pt = s.font_size_pt.min(9.0);
                    }
                }
                if is_header {
                    for s in &mut spans {
                        s.bold = true;
                    }
                }
                let list_indent = 10.0_f32.min((available - 16.0).max(0.0));
                let mut policy = crate::inline::HorizontalTextPolicy::from(&child.style);
                if child.style.overflow_wrap() != OverflowWrap::Normal {
                    policy.line_break = LineBreak::Anywhere;
                }
                let lines = crate::inline::layout_inline_spans_with_policy(
                    &spans,
                    (available - list_indent).max(16.0),
                    InlineLayoutOptions {
                        align: TextAlign::Left,
                        align_last: child.style.text_align_last,
                        line_height_override: Some(1.3),
                        first_line_indent_pt: -list_indent.min(8.0),
                    },
                    policy,
                    self.fonts,
                );
                for line in lines {
                    let h = line.line_height_pt;
                    items.push(TableCellFlowItem::Line {
                        y_offset: *cursor_y,
                        x_offset: list_indent,
                        line,
                    });
                    *cursor_y += h;
                }
            }
            return;
        }

        if tag == Some("pre") {
            let mut spans = Vec::new();
            self.collect_inline_spans(block_id, &mut spans, false, true, None, true);
            if spans.is_empty() {
                let text = collect_plain_text(self.tree, block_id);
                if !text.is_empty() {
                    let pre_fs = block.style.font_size_pt.clamp(6.0, 24.0);
                    spans.push(InlineSpan::plain(
                        text,
                        pre_fs,
                        false,
                        true,
                        ColorRgba::rgb(30, 35, 45),
                    ));
                }
            }
            if !spans.is_empty() {
                let code_pad = 3.0_f32;
                let code_w = (available - code_pad * 2.0).max(16.0);
                let mut policy = crate::inline::HorizontalTextPolicy::from(&block.style);
                if block.style.white_space == "pre-wrap"
                    || block.style.overflow_wrap() != OverflowWrap::Normal
                {
                    policy.line_break = LineBreak::Anywhere;
                }
                let lines = crate::inline::layout_inline_spans_with_policy(
                    &spans,
                    code_w,
                    InlineLayoutOptions {
                        align: TextAlign::Left,
                        align_last: block.style.text_align_last,
                        line_height_override: Some(1.3),
                        first_line_indent_pt: 0.0,
                    },
                    policy,
                    self.fonts,
                );
                let lines_h: f32 = lines.iter().map(|l| l.line_height_pt).sum();
                let pre_h = lines_h + code_pad * 2.0;
                let fill = block
                    .style
                    .background_color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or_else(|| PaintColor::rgb(245, 247, 250));
                let stroke = block
                    .style
                    .border_color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .map(|c| (c, block.style.border_width.block_start.max(0.4)))
                    .or_else(|| Some((PaintColor::rgb(210, 216, 224), 0.4)));
                items.push(TableCellFlowItem::PreBackground {
                    y_offset: *cursor_y,
                    w: available,
                    h: pre_h,
                    fill,
                    stroke,
                });
                let mut ly = *cursor_y + code_pad;
                for line in lines {
                    let h = line.line_height_pt;
                    items.push(TableCellFlowItem::Line {
                        y_offset: ly,
                        x_offset: code_pad,
                        line,
                    });
                    ly += h;
                }
                *cursor_y += pre_h + 2.0;
            }
            return;
        }

        let explicit_fs = cell_explicit_fs || block.style.has_explicit_font_size();
        let cell_align = match block.style.text_align {
            TextAlign::Start => TextAlign::Left,
            other => other,
        };
        let mut spans = Vec::new();
        self.collect_inline_spans(block_id, &mut spans, is_header, false, None, false);
        if spans.is_empty() {
            let text = collect_plain_text(self.tree, block_id);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let fallback_fs = if explicit_fs {
                    block.style.font_size_pt.clamp(6.0, 48.0)
                } else {
                    9.0
                };
                spans.push(InlineSpan::plain(
                    trimmed.to_owned(),
                    fallback_fs,
                    is_header,
                    false,
                    ColorRgba::BLACK,
                ));
            }
        } else {
            for s in &mut spans {
                if !explicit_fs {
                    s.font_size_pt = s.font_size_pt.min(9.0);
                }
                if is_header {
                    s.bold = true;
                }
            }
        }
        let fs = if explicit_fs {
            block.style.font_size_pt.clamp(6.0, 48.0)
        } else {
            block.style.font_size_pt.min(9.0)
        };
        let inset = block
            .style
            .margin
            .inline_start
            .to_pt(fs, 12.0, Some(available))
            .unwrap_or(0.0)
            .clamp(0.0, (available - 12.0).max(0.0));
        let indent = block
            .style
            .text_indent
            .and_then(|v| v.to_pt(fs, 12.0, Some(available)))
            .unwrap_or(0.0)
            .max(-inset);
        let mut policy = crate::inline::HorizontalTextPolicy::from(&block.style);
        if block.style.overflow_wrap() != OverflowWrap::Normal {
            policy.line_break = LineBreak::Anywhere;
        }
        let mut paragraph = crate::inline::layout_inline_spans_with_policy(
            &spans,
            (available - inset).max(12.0),
            InlineLayoutOptions {
                align: cell_align,
                align_last: block.style.text_align_last,
                line_height_override: Some(1.3),
                first_line_indent_pt: indent,
            },
            policy,
            self.fonts,
        );
        for line in &mut paragraph {
            line.inline_size_pt += inset;
            for run in &mut line.runs {
                run.inline_offset_pt += inset;
            }
        }
        for line in paragraph {
            let h = line.line_height_pt;
            items.push(TableCellFlowItem::Line {
                y_offset: *cursor_y,
                x_offset: 0.0,
                line,
            });
            *cursor_y += h;
        }
    }

    pub(super) fn measure_table_section<'a>(
        &mut self,
        row_ids: &'a [BoxId],
        raw_cells: Vec<RawTableCell>,
        col_widths: &[f32],
        pad: f32,
        table_explicit_fs: bool,
    ) -> MeasuredTableSection<'a> {
        let mut row_heights = vec![16.0_f32; row_ids.len()];
        let mut cells = Vec::with_capacity(raw_cells.len());
        let mut min_heights = Vec::with_capacity(raw_cells.len());

        for rc in raw_cells {
            let end_col = (rc.col + rc.colspan).min(col_widths.len());
            let cell_w: f32 = col_widths[rc.col..end_col].iter().sum();
            let row_explicit_fs = row_ids
                .get(rc.row)
                .is_some_and(|&rid| self.tree.get(rid).style.has_explicit_font_size());
            let cell = self.tree.get(rc.box_id);
            let (pad_top, pad_right, pad_bottom, pad_left) =
                resolve_cell_padding_pt(&cell.style, pad);
            let available = (cell_w - pad_left - pad_right).max(16.0);
            let cell_explicit_fs =
                table_explicit_fs || row_explicit_fs || cell.style.has_explicit_font_size();

            let has_rich_blocks = cell.children.iter().any(|&id| {
                let ch = self.tree.get(id);
                matches!(
                    ch.tag.as_deref(),
                    Some("p" | "ul" | "ol" | "pre" | "div" | "blockquote" | "img" | "svg")
                ) || matches!(
                    ch.kind,
                    BoxKind::Replaced(ReplacedKind::Svg { .. } | ReplacedKind::Image { .. })
                )
            });
            let single_block = [rc.box_id];
            let blocks: &[BoxId] = if has_rich_blocks {
                &cell.children
            } else {
                &single_block
            };

            let mut items = Vec::new();
            let mut cursor_y = 0.0_f32;
            for &block_id in blocks {
                self.layout_table_cell_block(
                    block_id,
                    rc.is_header,
                    cell_explicit_fs,
                    available,
                    &mut cursor_y,
                    &mut items,
                );
            }
            let min_h = cursor_y + pad_top + pad_bottom;
            min_heights.push(min_h);
            cells.push(PlacedTableCell {
                row: rc.row,
                col: rc.col,
                colspan: rc.colspan,
                rowspan: rc.rowspan,
                is_header: rc.is_header,
                header_scope: rc.header_scope,
                box_id: rc.box_id,
                items,
                content_h: cursor_y,
                pad_top,
                pad_bottom,
                pad_left,
            });
        }

        // Pass 1: single-row cells establish baseline row heights.
        for (cell, &min_h) in cells.iter().zip(min_heights.iter()) {
            if cell.rowspan == 1 {
                row_heights[cell.row] = row_heights[cell.row].max(min_h);
            }
        }
        // Pass 2: distribute any excess height of rowspan > 1 cells across their spanned rows.
        for (cell, &min_h) in cells.iter().zip(min_heights.iter()) {
            if cell.rowspan > 1 {
                let span_sum: f32 = row_heights[cell.row..cell.row + cell.rowspan].iter().sum();
                if min_h > span_sum {
                    let add = (min_h - span_sum) / cell.rowspan as f32;
                    for h in &mut row_heights[cell.row..cell.row + cell.rowspan] {
                        *h += add;
                    }
                }
            }
        }

        MeasuredTableSection {
            row_ids,
            row_heights,
            cells,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_table_band(
        &mut self,
        section: &MeasuredTableSection<'_>,
        rows: std::ops::Range<usize>,
        band: TableBand,
        base_x: f32,
        col_widths: &[f32],
        _pad: f32,
        params: &TableStyleParams,
    ) {
        if rows.is_empty() {
            return;
        }
        let h_gap = params.h_gap;
        let v_gap = params.v_gap;
        let mut col_offsets = Vec::with_capacity(col_widths.len() + 1);
        let mut x_acc = 0.0_f32;
        for &cw in col_widths {
            col_offsets.push(x_acc);
            x_acc += cw + h_gap;
        }
        col_offsets.push(x_acc);
        let total_w = x_acc;

        let band_start_y = self.current.cursor_y;
        let mut y_offsets = Vec::with_capacity(rows.len() + 1);
        let mut acc = 0.0_f32;
        for r in rows.clone() {
            y_offsets.push(acc);
            acc += section.row_heights[r] + v_gap;
        }
        let band_h = acc;
        if !band.repeated {
            for (row, y) in rows.clone().zip(&y_offsets) {
                let row_box = self.tree.get(section.row_ids[row]);
                if row_box.html_id.is_some() {
                    self.current.cursor_y = band_start_y + y;
                    self.record_anchor(&row_box.clone());
                }
            }
            self.current.cursor_y = band_start_y;
        }

        let mark_footer = band.is_footer && !band.repeated;
        let mut footer_rows_marked: std::collections::BTreeSet<usize> =
            std::collections::BTreeSet::new();
        for cell in &section.cells {
            if !rows.contains(&cell.row) {
                continue;
            }
            let end_col = (cell.col + cell.colspan).min(col_widths.len());
            let cell_x = base_x + h_gap + col_offsets[cell.col];
            let cell_w: f32 = col_widths[cell.col..end_col].iter().sum::<f32>()
                + h_gap * end_col.saturating_sub(cell.col + 1) as f32;
            let cell_y = band_start_y + y_offsets[cell.row - rows.start];
            let end_row = (cell.row + cell.rowspan).min(rows.end);
            let cell_h: f32 = section.row_heights[cell.row..end_row].iter().sum::<f32>()
                + v_gap * end_row.saturating_sub(cell.row + 1) as f32;
            let cell_box = self.tree.get(cell.box_id);
            if !band.repeated && cell_box.html_id.is_some() {
                let saved_y = self.current.cursor_y;
                self.current.cursor_y = cell_y;
                self.record_anchor(cell_box);
                self.current.cursor_y = saved_y;
            }

            let fill = cell_box
                .style
                .background_color
                .as_deref()
                .and_then(parse_css_paint_color)
                .or_else(|| cell.is_header.then(|| PaintColor::rgb(240, 243, 248)));
            let cell_bw = cell_box
                .style
                .border_width
                .block_start
                .max(cell_box.style.border_width.block_end)
                .max(cell_box.style.border_width.inline_start)
                .max(cell_box.style.border_width.inline_end);
            let stroke = if cell_bw > 0.0 {
                let bc = cell_box
                    .style
                    .border_color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .or_else(|| params.table_border.as_ref().map(|(c, _)| c.clone()))
                    .unwrap_or_else(|| PaintColor::rgb(190, 198, 210));
                Some((bc, cell_bw))
            } else if let Some((ref tc, tw)) = params.table_border {
                Some((tc.clone(), tw))
            } else {
                Some((PaintColor::rgb(190, 198, 210), 0.5))
            };
            let logical_row = band.first_row + cell.row;
            let cell_tag = SemanticTag::StructuredTableCell(TableCellTag {
                table: band.table.0,
                row: logical_row,
                column: cell.col,
                colspan: cell.colspan,
                rowspan: cell.rowspan,
                header: cell.is_header,
                header_scope: cell.header_scope,
                repeated: band.repeated,
            });
            let has_content = cell.items.iter().any(|item| match item {
                TableCellFlowItem::Line { line, .. } => !line.runs.is_empty(),
                TableCellFlowItem::Svg { .. } | TableCellFlowItem::RasterImage { .. } => true,
                TableCellFlowItem::PreBackground { .. } => false,
            });
            let explicit_border = cell_box.style.has_explicit_border();
            if cell_box.style.visibility() == Visibility::Visible {
                let rect_stroke = if explicit_border { None } else { stroke };
                if fill.is_some() || rect_stroke.is_some() || !has_content || mark_footer {
                    let rect_tag = if has_content {
                        if mark_footer {
                            footer_rows_marked.insert(logical_row);
                            SemanticTag::TableFooterBackground {
                                table: band.table.0,
                                row: logical_row,
                            }
                        } else {
                            SemanticTag::Artifact
                        }
                    } else {
                        cell_tag.clone()
                    };
                    self.current.items.push(TaggedDrawItem {
                        tag: rect_tag,
                        item: DrawItem::Rect {
                            rect: RectPt {
                                x: cell_x,
                                y: cell_y,
                                w: cell_w,
                                h: cell_h,
                            },
                            fill,
                            stroke: rect_stroke,
                        },
                    });
                }
                if explicit_border {
                    push_box_explicit_borders(
                        &mut self.current.items,
                        &cell_box.style,
                        RectPt {
                            x: cell_x,
                            y: cell_y,
                            w: cell_w,
                            h: cell_h,
                        },
                        [true, true, true, true],
                    );
                }
            }

            let inner_h = (cell_h - cell.pad_top - cell.pad_bottom).max(0.0);
            let align_y = match cell_box.style.vertical_align() {
                VerticalAlign::Middle => ((inner_h - cell.content_h) * 0.5).max(0.0),
                VerticalAlign::Bottom => (inner_h - cell.content_h).max(0.0),
                VerticalAlign::Top | VerticalAlign::Baseline => 0.0,
            };
            let content_origin_x = cell_x + cell.pad_left;
            let content_origin_y = cell_y + cell.pad_top + align_y;
            let saved_y = self.current.cursor_y;
            for item in &cell.items {
                match item {
                    TableCellFlowItem::PreBackground {
                        y_offset,
                        w,
                        h,
                        fill,
                        stroke,
                    } => {
                        self.current.items.push(TaggedDrawItem {
                            tag: SemanticTag::Artifact,
                            item: DrawItem::Rect {
                                rect: RectPt {
                                    x: content_origin_x,
                                    y: content_origin_y + *y_offset,
                                    w: *w,
                                    h: *h,
                                },
                                fill: Some(fill.clone()),
                                stroke: stroke.clone(),
                            },
                        });
                    }
                    TableCellFlowItem::Line {
                        y_offset,
                        x_offset,
                        line,
                    } => {
                        self.current.cursor_y = content_origin_y + *y_offset;
                        self.emit_shaped_line_raw(line, content_origin_x + *x_offset, &cell_tag);
                    }
                    TableCellFlowItem::Svg {
                        y_offset,
                        x_offset,
                        w,
                        h,
                        svg_bytes,
                    } => {
                        self.current.items.push(TaggedDrawItem {
                            tag: cell_tag.clone(),
                            item: DrawItem::Svg {
                                rect: RectPt {
                                    x: content_origin_x + *x_offset,
                                    y: content_origin_y + *y_offset,
                                    w: *w,
                                    h: *h,
                                },
                                svg_bytes: svg_bytes.clone(),
                            },
                        });
                    }
                    TableCellFlowItem::RasterImage {
                        y_offset,
                        x_offset,
                        w,
                        h,
                        data,
                        format,
                    } => {
                        self.current.items.push(TaggedDrawItem {
                            tag: cell_tag.clone(),
                            item: DrawItem::RasterImage {
                                rect: RectPt {
                                    x: content_origin_x + *x_offset,
                                    y: content_origin_y + *y_offset,
                                    w: *w,
                                    h: *h,
                                },
                                data: data.clone(),
                                format: *format,
                            },
                        });
                    }
                }
            }
            self.current.cursor_y = saved_y;
        }
        if mark_footer {
            for r in rows.clone() {
                let logical_row = band.first_row + r;
                if !footer_rows_marked.contains(&logical_row) {
                    self.current.items.push(TaggedDrawItem {
                        tag: SemanticTag::TableFooterBackground {
                            table: band.table.0,
                            row: logical_row,
                        },
                        item: DrawItem::Rect {
                            rect: RectPt {
                                x: 0.0,
                                y: 0.0,
                                w: 0.0,
                                h: 0.0,
                            },
                            fill: None,
                            stroke: None,
                        },
                    });
                }
            }
        }

        let table_style = self.tree.get(band.table).style.clone();
        if table_style.has_explicit_border() {
            push_box_explicit_borders(
                &mut self.current.items,
                &table_style,
                RectPt {
                    x: base_x,
                    y: band_start_y,
                    w: total_w,
                    h: band_h,
                },
                [band.draw_top_rule, true, band.draw_bottom_rule, true],
            );
        }
        self.current.cursor_y = band_start_y + band_h;
        self.current.has_content = true;
        self.current.mark_col_progress();
    }

    pub(super) fn layout_table(&mut self, b: &LayoutBox, indent_pt: f32) {
        let avail_w = (self.effective_content_w() - indent_pt).max(48.0);
        let (box_x, table_w) = super::types::resolve_horizontal_box_bounds(
            &b.style,
            self.current.content_x() + indent_pt,
            avail_w,
        );
        let table_x_offset = box_x - self.current.content_x();
        let params = TableStyleParams::from_style(&b.style);

        let mut parts = self.collect_table_parts(b, table_w);
        if parts.header_rows.is_empty()
            && parts.body_rows.is_empty()
            && parts.footer_rows.is_empty()
            && parts.top_captions.is_empty()
            && parts.bottom_captions.is_empty()
        {
            return;
        }

        let (raw_hdr, hdr_cols) = self.place_table_section_grid(&parts.header_rows, true);
        let (raw_body, body_cols) = self.place_table_section_grid(&parts.body_rows, false);
        let (raw_ftr, ftr_cols) = self.place_table_section_grid(&parts.footer_rows, false);
        let total_cols = hdr_cols.max(body_cols).max(ftr_cols).max(1);
        let cols_avail_w =
            (table_w - params.h_gap * (total_cols + 1) as f32).max(24.0 * total_cols as f32);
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
        let actual_table_w: f32 =
            col_widths.iter().sum::<f32>() + params.h_gap * (total_cols + 1) as f32;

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

        let caption_w = actual_table_w.max(table_w.min(48.0));
        let top_cap_lines: Vec<Vec<ShapedLine>> = parts
            .top_captions
            .iter()
            .map(|&cid| self.layout_table_caption_lines(cid, caption_w))
            .collect();
        let bottom_cap_lines: Vec<Vec<ShapedLine>> = parts
            .bottom_captions
            .iter()
            .map(|&cid| self.layout_table_caption_lines(cid, caption_w))
            .collect();
        let top_cap_h: f32 = top_cap_lines
            .iter()
            .filter(|ls| !ls.is_empty())
            .map(|ls| ls.iter().map(|l| l.line_height_pt).sum::<f32>() + 3.0)
            .sum();
        let bottom_cap_h: f32 = bottom_cap_lines
            .iter()
            .filter(|ls| !ls.is_empty())
            .map(|ls| ls.iter().map(|l| l.line_height_pt).sum::<f32>() + 3.0)
            .sum();

        let body_groups = compute_row_groups(body_sec.row_ids.len(), &body_sec.cells);
        let v_gap = params.v_gap;
        let header_h: f32 =
            hdr_sec.row_heights.iter().sum::<f32>() + v_gap * hdr_sec.row_ids.len() as f32;
        let body_h: f32 =
            body_sec.row_heights.iter().sum::<f32>() + v_gap * body_sec.row_ids.len() as f32;
        let footer_h: f32 =
            ftr_sec.row_heights.iter().sum::<f32>() + v_gap * ftr_sec.row_ids.len() as f32;
        let total_h = top_cap_h + v_gap + header_h + body_h + footer_h + bottom_cap_h;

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
        self.current.cursor_y += if mt > 0.0 { mt } else { 4.0 };
        if b.style.break_inside == BreakInside::Avoid
            && self.current.has_content
            && self.fragment_after_heading != Some(b.id)
            && total_h <= self.current.content_h()
            && total_h > self.current.remaining_h()
        {
            self.advance_column_or_page();
        } else {
            let first_body_h = body_groups
                .first()
                .map(|g| {
                    body_sec.row_heights[g.clone()].iter().sum::<f32>() + v_gap * g.len() as f32
                })
                .unwrap_or(0.0);
            let keep_start_h = top_cap_h + v_gap + header_h + first_body_h;
            if (!hdr_sec.cells.is_empty() || top_cap_h > 0.0)
                && self.current.has_content
                && keep_start_h > self.current.remaining_h()
                && keep_start_h <= self.current.content_h()
            {
                self.advance_column_or_page();
            }
        }
        self.update_anchor(b);

        for lines in &top_cap_lines {
            let base_x = self.current.content_x() + table_x_offset;
            self.emit_table_caption_lines(lines, base_x, true, b.id.0);
        }

        if v_gap > 0.0 {
            self.current.cursor_y += v_gap;
        }

        let has_hdr = !hdr_sec.cells.is_empty();
        let has_body = !body_groups.is_empty();
        let has_ftr = !ftr_sec.cells.is_empty();

        let header_band = TableBand {
            table: b.id,
            first_row: 0,
            repeated: false,
            is_footer: false,
            draw_top_rule: true,
            draw_bottom_rule: !has_body && !has_ftr,
        };
        let repeat_band = TableBand {
            repeated: true,
            draw_top_rule: true,
            draw_bottom_rule: false,
            ..header_band
        };
        let body_band = TableBand {
            first_row: hdr_sec.row_ids.len(),
            draw_top_rule: false,
            draw_bottom_rule: false,
            ..header_band
        };
        let footer_band = TableBand {
            first_row: hdr_sec.row_ids.len() + body_sec.row_ids.len(),
            is_footer: true,
            draw_top_rule: !has_hdr && !has_body,
            draw_bottom_rule: true,
            ..header_band
        };
        let repeat_footer_band = TableBand {
            repeated: true,
            draw_top_rule: false,
            draw_bottom_rule: true,
            ..footer_band
        };
        if has_hdr {
            let base_x = self.current.content_x() + table_x_offset;
            self.emit_table_band(
                &hdr_sec,
                0..hdr_sec.row_ids.len(),
                header_band,
                base_x,
                &col_widths,
                pad,
                &params,
            );
        }

        let repeat_hdr = has_hdr;
        let repeat_ftr = has_ftr && (header_h + footer_h) < self.current.content_h() * 0.75;
        let mut emitted_on_page = false;
        let group_count = body_groups.len();
        for (idx, group) in body_groups.into_iter().enumerate() {
            let group_h: f32 = body_sec.row_heights[group.clone()].iter().sum::<f32>()
                + v_gap * group.len() as f32;
            let reserve = if repeat_ftr { footer_h } else { 0.0 };
            let mut started_page = false;
            if (group_h + reserve) > self.current.remaining_h() && self.current.has_content {
                if repeat_ftr && emitted_on_page {
                    let base_x = self.current.content_x() + table_x_offset;
                    self.emit_table_band(
                        &ftr_sec,
                        0..ftr_sec.row_ids.len(),
                        repeat_footer_band,
                        base_x,
                        &col_widths,
                        pad,
                        &params,
                    );
                }
                self.advance_column_or_page();
                started_page = true;
                if v_gap > 0.0 {
                    self.current.cursor_y += v_gap;
                }
                if repeat_hdr && header_h < self.current.content_h() * 0.5 {
                    let base_x = self.current.content_x() + table_x_offset;
                    self.emit_table_band(
                        &hdr_sec,
                        0..hdr_sec.row_ids.len(),
                        repeat_band,
                        base_x,
                        &col_widths,
                        pad,
                        &params,
                    );
                    started_page = false;
                }
            }
            let base_x = self.current.content_x() + table_x_offset;
            let this_band = TableBand {
                draw_top_rule: (idx == 0 && !has_hdr) || started_page,
                draw_bottom_rule: idx + 1 == group_count && !has_ftr,
                ..body_band
            };
            self.emit_table_band(
                &body_sec,
                group,
                this_band,
                base_x,
                &col_widths,
                pad,
                &params,
            );
            emitted_on_page = true;
        }

        if has_ftr {
            if footer_h > self.current.remaining_h() && self.current.has_content {
                self.advance_column_or_page();
                if v_gap > 0.0 {
                    self.current.cursor_y += v_gap;
                }
                if repeat_hdr && header_h < self.current.content_h() * 0.5 {
                    let base_x = self.current.content_x() + table_x_offset;
                    self.emit_table_band(
                        &hdr_sec,
                        0..hdr_sec.row_ids.len(),
                        repeat_band,
                        base_x,
                        &col_widths,
                        pad,
                        &params,
                    );
                }
            }
            let base_x = self.current.content_x() + table_x_offset;
            self.emit_table_band(
                &ftr_sec,
                0..ftr_sec.row_ids.len(),
                footer_band,
                base_x,
                &col_widths,
                pad,
                &params,
            );
        }

        for lines in &bottom_cap_lines {
            let cap_h: f32 = lines.iter().map(|l| l.line_height_pt).sum::<f32>() + 3.0;
            if !lines.is_empty() && cap_h > self.current.remaining_h() && self.current.has_content {
                self.advance_column_or_page();
            }
            let base_x = self.current.content_x() + table_x_offset;
            self.emit_table_caption_lines(lines, base_x, false, b.id.0);
        }

        self.current.cursor_y += if mb > 0.0 { mb } else { 6.0 };
        self.current.mark_col_progress();
    }
}
