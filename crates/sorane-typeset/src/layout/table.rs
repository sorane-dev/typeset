// SPDX-License-Identifier: MIT OR Apache-2.0

//! 2D table grid layout with `colspan`/`rowspan`, atomic rowspan bands, and repeating `thead`.

use crate::{
    box_tree::{BoxId, BoxKind, LayoutBox, TableSectionKind},
    css::values::parse_length_percentage,
    inline::{ColorRgba, InlineLayoutOptions, InlineSpan, PaintColor, ShapedLine},
    style::{BreakInside, CaptionSide, TextAlign, WritingMode},
};

use super::{
    Paginator,
    types::{
        DrawItem, HeaderScope, MeasuredTableSection, PlacedTableCell, RawTableCell, RectPt,
        SemanticTag, TableCellTag, TaggedDrawItem, collect_plain_text, compute_row_groups,
    },
};

const MAX_TABLE_COLS_HINT: usize = 256;

#[derive(Clone, Copy)]
pub(super) struct TableBand {
    pub(super) table: BoxId,
    pub(super) first_row: usize,
    pub(super) repeated: bool,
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
        let row_count = row_ids.len();
        let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); row_count];
        let mut placed = Vec::new();
        let mut max_cols = 1usize;

        for (r, &tr_id) in row_ids.iter().enumerate() {
            let tr = self.tree.get(tr_id);
            let mut col = 0usize;
            for &cid in &tr.children {
                let cell = self.tree.get(cid);
                let (colspan, rowspan) = match cell.kind {
                    BoxKind::TableCell { colspan, rowspan } => {
                        ((colspan as usize).max(1), (rowspan as usize).max(1))
                    }
                    _ => continue,
                };
                let eff_rowspan = rowspan.min((row_count - r).max(1));
                loop {
                    let slot_free = (r..r + eff_rowspan).all(|rr| {
                        (col..col + colspan)
                            .all(|cc| !occupied[rr].get(cc).copied().unwrap_or(false))
                    });
                    if slot_free {
                        break;
                    }
                    col += 1;
                }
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
                col += colspan;
            }
        }
        (placed, max_cols)
    }

    pub(super) fn compute_table_column_widths(
        &mut self,
        total_cols: usize,
        table_w: f32,
        pad: f32,
        sections: &[&[RawTableCell]],
        col_width_hints: &[Option<f32>],
    ) -> Vec<f32> {
        let mut min_w = vec![32.0_f32; total_cols];
        let mut pref_w = vec![32.0_f32; total_cols];
        let max_single = (table_w * 0.65).max(48.0);

        for section in sections {
            for rc in *section {
                let text = collect_plain_text(self.tree, rc.box_id);
                let trimmed = text.trim();
                let mut natural_w = pad * 2.0 + 16.0;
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
                    for ch in trimmed.chars() {
                        let c_fid = self
                            .fonts
                            .select_font_for_char(ch, rc.is_header, false)
                            .unwrap_or(fid);
                        let mut buf = [0u8; 4];
                        let s = ch.encode_utf8(&mut buf);
                        unwrapped += self.fonts.shape_run(c_fid, s, 9.0).advance_pt;
                    }
                    natural_w = (unwrapped + pad * 2.0 + 4.0).min(max_single);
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

        let has_hints =
            (0..total_cols).any(|i| col_width_hints.get(i).copied().flatten().is_some());
        if has_hints {
            let mut widths = vec![0.0_f32; total_cols];
            let mut fixed_sum = 0.0_f32;
            let mut flex_indices = Vec::new();
            for (i, slot) in widths.iter_mut().enumerate().take(total_cols) {
                if let Some(hint) = col_width_hints.get(i).copied().flatten() {
                    let w = hint.max(16.0);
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
        let cap_box = self.tree.get(caption_id).clone();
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
    ) {
        if lines.is_empty() {
            return;
        }
        if !is_top {
            self.current.cursor_y += 3.0;
        }
        for line in lines {
            self.emit_line_at(line, base_x, self.current.cursor_y, &SemanticTag::Paragraph);
            self.current.cursor_y += line.line_height_pt;
        }
        if is_top {
            self.current.cursor_y += 3.0;
        }
        self.current.mark_col_progress();
    }

    pub(super) fn measure_table_section<'a>(
        &mut self,
        row_ids: &'a [BoxId],
        raw_cells: Vec<RawTableCell>,
        col_widths: &[f32],
        pad: f32,
    ) -> MeasuredTableSection<'a> {
        let mut row_heights = vec![16.0_f32; row_ids.len()];
        let mut cells = Vec::with_capacity(raw_cells.len());
        let mut min_heights = Vec::with_capacity(raw_cells.len());

        for rc in raw_cells {
            let end_col = (rc.col + rc.colspan).min(col_widths.len());
            let cell_w: f32 = col_widths[rc.col..end_col].iter().sum();
            // Keep direct paragraph boundaries in correspondence cells.
            let cell = self.tree.get(rc.box_id);
            let blocks = if cell
                .children
                .iter()
                .any(|&id| self.tree.get(id).tag.as_deref() == Some("p"))
            {
                cell.children.clone()
            } else {
                vec![rc.box_id]
            };
            let mut lines = Vec::new();
            for block in blocks {
                if matches!(&self.tree.get(block).kind, BoxKind::Text(t) if t.trim().is_empty()) {
                    continue;
                }
                let cell_align = match self.tree.get(block).style.text_align {
                    TextAlign::Start => TextAlign::Left,
                    other => other,
                };
                let mut spans = Vec::new();
                self.collect_inline_spans(block, &mut spans, rc.is_header, false, None, false);
                if spans.is_empty() {
                    let text = collect_plain_text(self.tree, block);
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        spans.push(InlineSpan::plain(
                            trimmed.to_owned(),
                            9.0,
                            rc.is_header,
                            false,
                            ColorRgba::BLACK,
                        ));
                    }
                } else {
                    for s in &mut spans {
                        s.font_size_pt = s.font_size_pt.min(9.0);
                        if rc.is_header {
                            s.bold = true;
                        }
                    }
                }
                let style = &self.tree.get(block).style;
                let available = (cell_w - pad * 2.0).max(16.);
                let fs = style.font_size_pt.min(9.);
                let inset = style
                    .margin
                    .inline_start
                    .to_pt(fs, 12., Some(available))
                    .unwrap_or(0.)
                    .clamp(0., available - 12.);
                let indent = style
                    .text_indent
                    .and_then(|v| v.to_pt(fs, 12., Some(available)))
                    .unwrap_or(0.)
                    .max(-inset);
                let mut paragraph = crate::inline::layout_inline_spans_with_policy(
                    &spans,
                    available - inset,
                    InlineLayoutOptions {
                        align: cell_align,
                        align_last: style.text_align_last,
                        line_height_override: Some(1.3),
                        first_line_indent_pt: indent,
                    },
                    crate::inline::HorizontalTextPolicy::from(style),
                    self.fonts,
                );
                for line in &mut paragraph {
                    line.inline_size_pt += inset;
                    for run in &mut line.runs {
                        run.inline_offset_pt += inset;
                    }
                }
                lines.extend(paragraph);
            }
            let min_h = lines.iter().map(|l| l.line_height_pt).sum::<f32>() + pad * 2.0;
            min_heights.push(min_h);
            cells.push(PlacedTableCell {
                row: rc.row,
                col: rc.col,
                colspan: rc.colspan,
                rowspan: rc.rowspan,
                is_header: rc.is_header,
                header_scope: rc.header_scope,
                box_id: rc.box_id,
                lines,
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

    pub(super) fn emit_table_band(
        &mut self,
        section: &MeasuredTableSection<'_>,
        rows: std::ops::Range<usize>,
        band: TableBand,
        base_x: f32,
        col_widths: &[f32],
        pad: f32,
    ) {
        if rows.is_empty() {
            return;
        }
        let mut col_offsets = Vec::with_capacity(col_widths.len() + 1);
        let mut x_acc = 0.0_f32;
        for &cw in col_widths {
            col_offsets.push(x_acc);
            x_acc += cw;
        }
        col_offsets.push(x_acc);

        let band_start_y = self.current.cursor_y;
        let mut y_offsets = Vec::with_capacity(rows.len() + 1);
        let mut acc = 0.0_f32;
        for r in rows.clone() {
            y_offsets.push(acc);
            acc += section.row_heights[r];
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

        for cell in &section.cells {
            if !rows.contains(&cell.row) {
                continue;
            }
            let end_col = (cell.col + cell.colspan).min(col_widths.len());
            let cell_x = base_x + col_offsets[cell.col];
            let cell_w: f32 = col_widths[cell.col..end_col].iter().sum();
            let cell_y = band_start_y + y_offsets[cell.row - rows.start];
            let end_row = (cell.row + cell.rowspan).min(rows.end);
            let cell_h: f32 = section.row_heights[cell.row..end_row].iter().sum();
            let cell_box = self.tree.get(cell.box_id).clone();
            if !band.repeated && cell_box.html_id.is_some() {
                let saved_y = self.current.cursor_y;
                self.current.cursor_y = cell_y;
                self.record_anchor(&cell_box);
                self.current.cursor_y = saved_y;
            }

            let fill = cell_box
                .style
                .background_color
                .as_deref()
                .and_then(crate::inline::parse_css_paint_color)
                .or_else(|| cell.is_header.then(|| PaintColor::rgb(240, 243, 248)));
            let cell_tag = SemanticTag::StructuredTableCell(TableCellTag {
                table: band.table.0,
                row: band.first_row + cell.row,
                column: cell.col,
                colspan: cell.colspan,
                rowspan: cell.rowspan,
                header: cell.is_header,
                header_scope: cell.header_scope,
                repeated: band.repeated,
            });
            let has_text = cell.lines.iter().any(|line| !line.runs.is_empty());
            self.current.items.push(TaggedDrawItem {
                tag: if has_text {
                    SemanticTag::Artifact
                } else {
                    cell_tag.clone()
                },
                item: DrawItem::Rect {
                    rect: RectPt {
                        x: cell_x,
                        y: cell_y,
                        w: cell_w,
                        h: cell_h,
                    },
                    fill,
                    stroke: Some((PaintColor::rgb(190, 198, 210), 0.5)),
                },
            });
            let saved_y = self.current.cursor_y;
            self.current.cursor_y = cell_y + pad;
            for line in &cell.lines {
                self.emit_shaped_line(line, cell_x + pad, &cell_tag);
            }
            self.current.cursor_y = saved_y;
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
        self.merge_cell_width_hints(
            &mut parts.col_width_hints,
            &[&raw_hdr, &raw_body, &raw_ftr],
            total_cols,
            table_w,
        );

        let pad = 4.0_f32;
        let col_widths = self.compute_table_column_widths(
            total_cols,
            table_w,
            pad,
            &[&raw_hdr, &raw_body, &raw_ftr],
            &parts.col_width_hints,
        );
        let actual_table_w: f32 = col_widths.iter().sum();

        let hdr_sec = self.measure_table_section(&parts.header_rows, raw_hdr, &col_widths, pad);
        let body_sec = self.measure_table_section(&parts.body_rows, raw_body, &col_widths, pad);
        let ftr_sec = self.measure_table_section(&parts.footer_rows, raw_ftr, &col_widths, pad);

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
        let header_h: f32 = hdr_sec.row_heights.iter().sum();
        let body_h: f32 = body_sec.row_heights.iter().sum();
        let footer_h: f32 = ftr_sec.row_heights.iter().sum();
        let total_h = top_cap_h + header_h + body_h + footer_h + bottom_cap_h;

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
            && total_h <= self.current.content_h()
            && total_h > self.current.remaining_h()
        {
            self.advance_column_or_page();
        } else {
            let first_body_h = body_groups
                .first()
                .map(|g| body_sec.row_heights[g.clone()].iter().sum::<f32>())
                .unwrap_or(0.0);
            let keep_start_h = top_cap_h + header_h + first_body_h;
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
            self.emit_table_caption_lines(lines, base_x, true);
        }

        let header_band = TableBand {
            table: b.id,
            first_row: 0,
            repeated: false,
        };
        let repeat_band = TableBand {
            repeated: true,
            ..header_band
        };
        let body_band = TableBand {
            first_row: hdr_sec.row_ids.len(),
            ..header_band
        };
        let footer_band = TableBand {
            first_row: hdr_sec.row_ids.len() + body_sec.row_ids.len(),
            ..header_band
        };
        let repeat_footer_band = TableBand {
            repeated: true,
            ..footer_band
        };
        if !hdr_sec.cells.is_empty() {
            let base_x = self.current.content_x() + table_x_offset;
            self.emit_table_band(
                &hdr_sec,
                0..hdr_sec.row_ids.len(),
                header_band,
                base_x,
                &col_widths,
                pad,
            );
        }

        let repeat_hdr = !hdr_sec.cells.is_empty();
        let repeat_ftr =
            !ftr_sec.cells.is_empty() && (header_h + footer_h) < self.current.content_h() * 0.75;
        let mut emitted_on_page = false;
        for group in body_groups {
            let group_h: f32 = body_sec.row_heights[group.clone()].iter().sum();
            let reserve = if repeat_ftr { footer_h } else { 0.0 };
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
                    );
                }
                self.advance_column_or_page();
                if repeat_hdr && header_h < self.current.content_h() * 0.5 {
                    let base_x = self.current.content_x() + table_x_offset;
                    self.emit_table_band(
                        &hdr_sec,
                        0..hdr_sec.row_ids.len(),
                        repeat_band,
                        base_x,
                        &col_widths,
                        pad,
                    );
                }
            }
            let base_x = self.current.content_x() + table_x_offset;
            self.emit_table_band(&body_sec, group, body_band, base_x, &col_widths, pad);
            emitted_on_page = true;
        }

        if !ftr_sec.cells.is_empty() {
            if footer_h > self.current.remaining_h() && self.current.has_content {
                self.advance_column_or_page();
                if repeat_hdr && header_h < self.current.content_h() * 0.5 {
                    let base_x = self.current.content_x() + table_x_offset;
                    self.emit_table_band(
                        &hdr_sec,
                        0..hdr_sec.row_ids.len(),
                        repeat_band,
                        base_x,
                        &col_widths,
                        pad,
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
            );
        }

        for lines in &bottom_cap_lines {
            let cap_h: f32 = lines.iter().map(|l| l.line_height_pt).sum::<f32>() + 3.0;
            if !lines.is_empty() && cap_h > self.current.remaining_h() && self.current.has_content {
                self.advance_column_or_page();
            }
            let base_x = self.current.content_x() + table_x_offset;
            self.emit_table_caption_lines(lines, base_x, false);
        }

        self.current.cursor_y += if mb > 0.0 { mb } else { 6.0 };
        self.current.mark_col_progress();
    }
}
