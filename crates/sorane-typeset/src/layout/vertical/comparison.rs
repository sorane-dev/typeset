// SPDX-License-Identifier: MIT OR Apache-2.0
//! Paired vertical amendment tables. A single th pair is repeated on each continuation.
use super::*;
use crate::layout::{
    TableCellTag, parse_css_paint_color,
    taffy_bridge::{DecodedDataImage, decode_data_uri_image},
    types::shift_draw_items_xy,
};
use crate::style::HangingPunctuation;

const PAD: f32 = 4.;

struct EmbeddedStrip {
    line_idx: usize,
    width_pt: f32,
    height_pt: f32,
    items: Vec<TaggedDrawItem>,
}

struct Cell {
    lines: Vec<VerticalShapedLine>,
    langs: Vec<Vec<Option<String>>>,
    segments: Vec<(std::ops::Range<usize>, TableCellTag)>,
    extras: Vec<EmbeddedStrip>,
}

struct Pair {
    cells: Vec<Cell>,
    continuous: bool,
    pitches: Vec<f32>,
}

impl Pair {
    fn width(&self) -> f32 {
        2. * PAD + self.pitches.iter().sum::<f32>()
    }
}

impl Paginator<'_> {
    // Each HTML row is one correspondence. Reserve the same horizontal
    // extent above and below the rule, including an entirely empty side.
    pub(super) fn try_vertical_comparison(&mut self, table: &LayoutBox, top: f32) -> bool {
        let half = (self.current.vertical_inline_h() - top) / 2.0;
        if half < 24.0 + PAD * 2.0 {
            return false;
        }
        let significant = |id: &&BoxId| !matches!(&self.tree.get(**id).kind, BoxKind::Text(s) if s.trim().is_empty());
        let mut rows = Vec::new();
        for &id in table.children.iter().filter(significant) {
            let section = self.tree.get(id);
            match section.kind {
                BoxKind::TableSection(_) => {
                    rows.extend(section.children.iter().filter(significant).copied())
                }
                BoxKind::TableRow => rows.push(id),
                _ => return false,
            }
        }
        if rows.is_empty() {
            return false;
        }
        // Validate the entire grid before painting. One group ends where
        // neither side has a pending rowspan.
        let continuous = table
            .dom_node
            .and_then(|id| self.doc.dom.attr(id, "data-rules"))
            .or_else(|| {
                table
                    .style
                    .custom_properties
                    .get("--sorane-comparison-rules")
                    .map(|v| v.trim())
            })
            == Some("continuous");
        let mut groups = Vec::new();
        let mut rows = rows.into_iter().peekable();
        while let Some(id) = rows.next() {
            let mut ids = self
                .tree
                .get(id)
                .children
                .iter()
                .filter(significant)
                .copied();
            let Some(first) = ids.next() else {
                return false;
            };
            let Some(second) = ids.next() else {
                if !matches!(
                    self.tree.get(first).kind,
                    BoxKind::TableCell {
                        colspan: 2,
                        rowspan: 1
                    }
                ) || !self.comparison_content(first)
                {
                    return false;
                }
                groups.push(vec![vec![first]]);
                continue;
            };
            if ids.next().is_some() {
                return false;
            }
            let mut sides = vec![vec![first], vec![second]];
            let mut left = [0u16; 2];
            loop {
                for (i, side) in sides.iter().enumerate() {
                    if left[i] == 0 {
                        let Some(&id) = side.last() else {
                            return false;
                        };
                        let BoxKind::TableCell {
                            colspan: 1,
                            rowspan: n @ 1..,
                        } = self.tree.get(id).kind
                        else {
                            return false;
                        };
                        if !self.comparison_content(id) {
                            return false;
                        }
                        left[i] = n;
                    }
                    left[i] -= 1;
                }
                if left == [0, 0] {
                    break;
                }
                let Some(id) = rows.next() else {
                    return false;
                };
                let mut ids = self
                    .tree
                    .get(id)
                    .children
                    .iter()
                    .filter(significant)
                    .copied();
                for (i, side) in sides.iter_mut().enumerate() {
                    if left[i] == 0 {
                        let Some(id) = ids.next() else {
                            return false;
                        };
                        side.push(id);
                    }
                }
                if ids.next().is_some() {
                    return false;
                }
            }
            groups.push(sides);
        }
        let saved_fn_seq = self.footnote_seq;
        let saved_fn_streams = self.footnote_stream_seqs.clone();
        let max_page_strip_w = (self.current.page_content_w() - 2.0 * PAD).max(36.0);
        let mut pairs = groups.into_iter().peekable();
        let header = if pairs.len() > 1
            && pairs.peek().is_some_and(|sides| {
                sides.len() == 2
                    && sides.iter().all(|ids| {
                        ids.len() == 1 && self.tree.get(ids[0]).tag.as_deref() == Some("th")
                    })
            }) {
            pairs.next().map(|pair| {
                self.shape_pair(pair, half, false, table.id, 0, max_page_strip_w.min(140.0))
            })
        } else {
            None
        };
        let header_width = header.as_ref().map_or(0., Pair::width);
        let capacity = self.current.page_content_w() - header_width;
        let max_strip_w = (capacity - 2.0 * PAD).clamp(36.0, 180.0);
        // Avoid emitting partial output before falling back on a too-small master.
        let mut logical_row = usize::from(header.is_some());
        let rows: Vec<_> = pairs
            .map(|ids| {
                let pair =
                    self.shape_pair(ids, half, continuous, table.id, logical_row, max_strip_w);
                logical_row = pair
                    .cells
                    .iter()
                    .flat_map(|cell| &cell.segments)
                    .map(|(_, tag)| tag.row + tag.rowspan)
                    .max()
                    .unwrap_or(logical_row);
                pair
            })
            .collect();
        if rows
            .iter()
            .any(|row| row.pitches.iter().any(|p| p + 2. * PAD > capacity))
        {
            self.footnote_seq = saved_fn_seq;
            self.footnote_stream_seqs = saved_fn_streams;
            return false;
        }
        self.current.island_x = None;
        let mut needs_header = true;
        let mut first = true;
        let mut painted_header = false;
        for pair in rows {
            let mut start = 0;
            while start < pair.pitches.len() {
                let reserve = if needs_header { header_width } else { 0. };
                let minimum = if start == 0 && pair.width() <= capacity {
                    pair.width()
                } else {
                    pair.pitches[start] + 2. * PAD
                };
                if self.current.has_content
                    && self.current.remaining_block_w() + 0.001 < reserve + minimum
                {
                    self.advance_vertical_column();
                    needs_header = true;
                }
                if first {
                    self.update_anchor(table);
                    first = false;
                }
                if needs_header && let Some(head) = &header {
                    self.paint_pair(head, 0..head.pitches.len(), top, half, painted_header);
                    painted_header = true;
                }
                needs_header = false;
                let mut end = start + 1;
                let mut width = pair.pitches[start] + 2. * PAD;
                while end < pair.pitches.len()
                    && width + pair.pitches[end] <= self.current.remaining_block_w() + 0.001
                {
                    width += pair.pitches[end];
                    end += 1;
                }
                self.paint_pair(&pair, start..end, top, half, false);
                start = end;
            }
        }
        self.current.cursor_x -= 6.;
        true
    }

    fn shape_pair(
        &mut self,
        sides: Vec<Vec<BoxId>>,
        half: f32,
        continuous: bool,
        table: BoxId,
        first_row: usize,
        max_strip_w: f32,
    ) -> Pair {
        let extent = 2. * half / sides.len() as f32;
        let header_pair = sides
            .iter()
            .all(|ids| ids.len() == 1 && self.tree.get(ids[0]).tag.as_deref() == Some("th"));
        let mut cells = Vec::new();
        for (column, ids) in sides.into_iter().enumerate() {
            let mut lines = Vec::new();
            let mut langs = Vec::new();
            let mut segments = Vec::new();
            let mut extras = Vec::new();
            let mut row = first_row;
            for id in ids {
                let before = lines.len();
                let cell = self.tree.get(id);
                let header = cell.tag.as_deref() == Some("th");
                let BoxKind::TableCell { colspan, rowspan } = cell.kind else {
                    unreachable!("comparison grid validated before shaping");
                };
                let tag = TableCellTag {
                    table: table.0,
                    row,
                    column,
                    colspan: colspan.into(),
                    rowspan: rowspan.into(),
                    header,
                    header_scope: self.table_header_scope(cell, !header_pair && column == 0),
                    repeated: false,
                };
                row += usize::from(rowspan);
                let blocks = if cell.children.iter().any(|&c| {
                    let k = &self.tree.get(c).kind;
                    k.is_block_level() || matches!(k, BoxKind::Replaced(_) | BoxKind::Table)
                }) {
                    cell.children.clone()
                } else {
                    vec![id]
                };
                let length = extent - 2. * PAD;
                for block in blocks {
                    if matches!(&self.tree.get(block).kind, BoxKind::Text(s) if s.trim().is_empty())
                    {
                        continue;
                    }
                    self.shape_comparison_block(
                        block,
                        header,
                        length,
                        max_strip_w,
                        &mut lines,
                        &mut langs,
                        &mut extras,
                    );
                }
                if before == lines.len() {
                    lines.push(VerticalShapedLine {
                        runs: Vec::new(),
                        inline_size_pt: 0.,
                        line_pitch_pt: 12.,
                        has_ruby: false,
                        footnote_calls: Vec::new(),
                    });
                    langs.push(Vec::new());
                }
                segments.push((before..lines.len(), tag));
            }
            cells.push(Cell {
                lines,
                langs,
                segments,
                extras,
            });
        }
        let n = cells.iter().map(|cell| cell.lines.len()).max().unwrap_or(1);
        let pitches: Vec<f32> = (0..n)
            .map(|index| {
                cells
                    .iter()
                    .filter_map(|cell| cell.lines.get(index))
                    .map(|l| l.line_pitch_pt)
                    .fold(12_f32, f32::max)
            })
            .collect();
        for cell in &mut cells {
            for (line, pitch) in cell.lines.iter_mut().zip(&pitches) {
                line.line_pitch_pt = *pitch;
            }
        }
        Pair {
            cells,
            pitches,
            continuous,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_comparison_block(
        &mut self,
        block: BoxId,
        header: bool,
        length: f32,
        max_strip_w: f32,
        lines: &mut Vec<VerticalShapedLine>,
        langs: &mut Vec<Vec<Option<String>>>,
        extras: &mut Vec<EmbeddedStrip>,
    ) {
        let kind = self.tree.get(block).kind.clone();
        match kind {
            BoxKind::Replaced(ref rk) => {
                if let Some(strip) =
                    self.render_embedded_replaced_strip(block, rk, max_strip_w, length, lines.len())
                {
                    lines.push(VerticalShapedLine {
                        runs: Vec::new(),
                        inline_size_pt: strip.height_pt,
                        line_pitch_pt: strip.width_pt.max(12.0),
                        has_ruby: false,
                        footnote_calls: Vec::new(),
                    });
                    langs.push(Vec::new());
                    extras.push(strip);
                }
                return;
            }
            BoxKind::Table => {
                if let Some(strip) =
                    self.render_embedded_table_strip(block, max_strip_w, length, lines.len())
                {
                    lines.push(VerticalShapedLine {
                        runs: Vec::new(),
                        inline_size_pt: strip.height_pt,
                        line_pitch_pt: strip.width_pt.max(12.0),
                        has_ruby: false,
                        footnote_calls: Vec::new(),
                    });
                    langs.push(Vec::new());
                    extras.push(strip);
                }
                return;
            }
            _ => {}
        }

        let block_lang = self.tree.get(block).style.lang.clone();

        // If a block container wraps embedded Replaced/Table children, split around them so
        // surrounding text stays vertical while embedded elements occupy their own strips.
        let children = self.tree.get(block).children.clone();
        let has_direct_embedded = children
            .iter()
            .any(|&c| matches!(self.tree.get(c).kind, BoxKind::Replaced(_) | BoxKind::Table));
        if has_direct_embedded {
            let mut pending_items = Vec::new();
            let mut pending_langs = Vec::new();
            for child in children {
                if matches!(
                    self.tree.get(child).kind,
                    BoxKind::Replaced(_) | BoxKind::Table
                ) {
                    if !pending_items.is_empty() {
                        self.flush_comparison_vertical_items(
                            block,
                            &pending_items,
                            &pending_langs,
                            length,
                            lines,
                            langs,
                        );
                        pending_items.clear();
                        pending_langs.clear();
                    }
                    self.shape_comparison_block(
                        child,
                        header,
                        length,
                        max_strip_w,
                        lines,
                        langs,
                        extras,
                    );
                } else {
                    self.quote_depth = 0;
                    self.collect_vertical_items(
                        child,
                        &mut pending_items,
                        &mut pending_langs,
                        &VerticalStyleCtx {
                            bold: header,
                            lang: block_lang.clone(),
                            ..Default::default()
                        },
                    );
                }
            }
            if !pending_items.is_empty() {
                self.flush_comparison_vertical_items(
                    block,
                    &pending_items,
                    &pending_langs,
                    length,
                    lines,
                    langs,
                );
            }
            return;
        }

        let mut items = Vec::new();
        let mut item_langs = Vec::new();
        self.quote_depth = 0;
        self.collect_vertical_items(
            block,
            &mut items,
            &mut item_langs,
            &VerticalStyleCtx {
                bold: header,
                lang: block_lang,
                ..Default::default()
            },
        );
        self.flush_comparison_vertical_items(block, &items, &item_langs, length, lines, langs);
    }

    fn flush_comparison_vertical_items(
        &self,
        style_box: BoxId,
        items: &[VerticalInlineItem],
        item_langs: &[Option<String>],
        length: f32,
        lines: &mut Vec<VerticalShapedLine>,
        langs: &mut Vec<Vec<Option<String>>>,
    ) {
        let style = &self.tree.get(style_box).style;
        let start = style
            .margin
            .inline_start
            .to_pt(style.font_size_pt, 12., Some(length))
            .unwrap_or(0.)
            .clamp(0., (length - 24.).max(0.));
        let indent = style
            .text_indent
            .and_then(|v| v.to_pt(style.font_size_pt, 12., Some(length)))
            .unwrap_or(0.)
            .max(-start);
        let (mut paragraph, p_langs) = layout_vertical_with_spacing_and_langs(
            items,
            item_langs,
            length - start,
            style.into(),
            HangingPunctuation::None,
            resolve_line_height_mult(style.line_height.as_deref(), style.font_size_pt, 1.6),
            VerticalLayoutOptions {
                first_line_indent_pt: indent,
                justify: style.text_align == TextAlign::Justify,
            },
            self.fonts,
        );
        for l in &mut paragraph {
            // Center the visible characters, excluding trailing tracking.
            let tracking = if l
                .runs
                .last()
                .is_some_and(|r| r.cross_offset_pt.abs() < 0.001 && r.rotation_deg == 0.)
            {
                style.letter_spacing_pt
            } else {
                0.
            };
            let slack = (length - start - l.inline_size_pt + tracking).max(0.);
            let offset = start
                + match style.text_align {
                    TextAlign::Center => slack * 0.5,
                    TextAlign::End => slack,
                    _ => 0.,
                };
            for r in &mut l.runs {
                r.inline_offset_pt += offset;
            }
            l.inline_size_pt += start;
        }
        lines.extend(paragraph);
        langs.extend(p_langs);
    }

    fn render_embedded_replaced_strip(
        &mut self,
        box_id: BoxId,
        kind: &ReplacedKind,
        max_w: f32,
        max_h: f32,
        line_idx: usize,
    ) -> Option<EmbeddedStrip> {
        let b = self.tree.get(box_id).clone();
        match kind {
            ReplacedKind::Svg { xml } => {
                if xml.len() > crate::svg_compat::MAX_SVG_BYTES {
                    return None;
                }
                let bytes = xml.as_bytes();
                let (iw, ih) = measure_svg_intrinsic_size(bytes, &self.usvg_fontdb, (72.0, 48.0));
                let scale = (max_w / iw).min(max_h / ih).min(1.0);
                let w = (iw * scale).max(4.0);
                let h = (ih * scale).max(4.0);
                Some(EmbeddedStrip {
                    line_idx,
                    width_pt: w + 4.0,
                    height_pt: h,
                    items: vec![TaggedDrawItem {
                        tag: SemanticTag::Figure { alt: String::new() },
                        item: DrawItem::Svg {
                            rect: RectPt {
                                x: 2.0,
                                y: 0.0,
                                w,
                                h,
                            },
                            svg_bytes: bytes.to_vec(),
                        },
                    }],
                })
            }
            ReplacedKind::Image { src, alt } => {
                let (decoded, iw, ih) = decode_data_uri_image(src, &self.usvg_fontdb)?;
                let scale = (max_w / iw).min(max_h / ih).min(1.0);
                let w = (iw * scale).max(4.0);
                let h = (ih * scale).max(4.0);
                let item = match decoded {
                    DecodedDataImage::Svg(bytes) => DrawItem::Svg {
                        rect: RectPt {
                            x: 2.0,
                            y: 0.0,
                            w,
                            h,
                        },
                        svg_bytes: bytes,
                    },
                    DecodedDataImage::Raster(data, format) => DrawItem::RasterImage {
                        rect: RectPt {
                            x: 2.0,
                            y: 0.0,
                            w,
                            h,
                        },
                        data,
                        format,
                    },
                };
                Some(EmbeddedStrip {
                    line_idx,
                    width_pt: w + 4.0,
                    height_pt: h,
                    items: vec![TaggedDrawItem {
                        tag: SemanticTag::Figure { alt: alt.clone() },
                        item,
                    }],
                })
            }
            ReplacedKind::MathMl { xml } => {
                let math_node = b
                    .dom_node
                    .and_then(|nid| parse_mathml_dom(&self.doc.dom, nid))
                    .or_else(|| parse_mathml_xml(xml))?;
                let fs = b.style.font_size_pt.clamp(7.0, 16.0);
                let color = b
                    .style
                    .color
                    .as_deref()
                    .and_then(parse_css_paint_color)
                    .unwrap_or(PaintColor::BLACK);
                let env = MathEnv {
                    base_font_size_pt: fs,
                    display_style: false,
                    script_level: 0,
                    cramped: false,
                    color,
                    font_family: b.style.font_family.clone(),
                    variant: None,
                    background: None,
                };
                let mut math = layout_math(&math_node, &env, self.fonts);
                let mh = (math.ascent_pt + math.descent_pt).max(1.0);
                let scale = (max_w / math.width_pt.max(1.0)).min(max_h / mh).min(1.0);
                if scale < 1.0 {
                    math.scale(scale);
                }
                let mut items = Vec::new();
                emit_math_box(
                    &mut items,
                    &math,
                    2.0,
                    math.ascent_pt,
                    &SemanticTag::Paragraph,
                    None,
                );
                Some(EmbeddedStrip {
                    line_idx,
                    width_pt: math.width_pt + 4.0,
                    height_pt: math.ascent_pt + math.descent_pt,
                    items,
                })
            }
        }
    }

    fn render_embedded_table_strip(
        &mut self,
        table_id: BoxId,
        max_w: f32,
        max_h: f32,
        line_idx: usize,
    ) -> Option<EmbeddedStrip> {
        let table = self.tree.get(table_id).clone();
        let mut row_ids = Vec::new();
        for &cid in &table.children {
            let child = self.tree.get(cid);
            match child.kind {
                BoxKind::TableSection(_) => {
                    for &rid in &child.children {
                        if matches!(self.tree.get(rid).kind, BoxKind::TableRow) {
                            row_ids.push(rid);
                        }
                    }
                }
                BoxKind::TableRow => row_ids.push(cid),
                _ => {}
            }
        }
        if row_ids.is_empty() {
            return None;
        }
        let mut rows: Vec<Vec<BoxId>> = Vec::with_capacity(row_ids.len());
        let mut ncols = 0usize;
        for rid in row_ids {
            let cells: Vec<BoxId> = self
                .tree
                .get(rid)
                .children
                .iter()
                .copied()
                .filter(|&cid| matches!(self.tree.get(cid).kind, BoxKind::TableCell { .. }))
                .collect();
            if !cells.is_empty() {
                ncols = ncols.max(cells.len());
                rows.push(cells);
            }
        }
        if rows.is_empty() || ncols == 0 {
            return None;
        }

        let table_w = max_w.clamp(48.0, 160.0);
        let col_w = table_w / ncols as f32;
        let pad_x = 3.0_f32;
        let pad_y = 2.0_f32;
        let cell_inner_w = (col_w - pad_x * 2.0).max(12.0);
        let cell_fs = (table.style.font_size_pt * 0.8).clamp(6.0, 9.0);

        let before_items = self.current.items.len();
        let mut cur_y = 0.0_f32;

        for (r_idx, row_cells) in rows.iter().enumerate() {
            let mut laid_cells: Vec<(bool, Vec<crate::inline::ShapedLine>)> =
                Vec::with_capacity(row_cells.len());
            let mut row_h = cell_fs * 1.3 + pad_y * 2.0;
            for &cid in row_cells {
                let cell = self.tree.get(cid);
                let is_th = cell.tag.as_deref() == Some("th");
                let mut spans = Vec::new();
                self.collect_inline_spans(cid, &mut spans, is_th, false, None, false);
                for sp in &mut spans {
                    sp.font_size_pt = sp.font_size_pt.min(cell_fs);
                }
                let shaped = layout_inline_spans(
                    &spans,
                    cell_inner_w,
                    cell.style.text_align,
                    Some(1.25),
                    self.fonts,
                );
                let ch: f32 = shaped.iter().map(|l| l.line_height_pt).sum::<f32>() + pad_y * 2.0;
                row_h = row_h.max(ch);
                laid_cells.push((is_th, shaped));
            }
            if cur_y + row_h > max_h && r_idx > 0 {
                break;
            }
            for (c_idx, (is_th, shaped)) in laid_cells.into_iter().enumerate() {
                let cx = 2.0 + c_idx as f32 * col_w;
                let fill = is_th.then_some(PaintColor::Rgba(ColorRgba::rgb(240, 243, 248)));
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Rect {
                        rect: RectPt {
                            x: cx,
                            y: cur_y,
                            w: col_w,
                            h: row_h,
                        },
                        fill,
                        stroke: Some((PaintColor::Rgba(ColorRgba::rgb(90, 95, 105)), 0.4)),
                    },
                });
                let cell_tag = if is_th {
                    SemanticTag::TableHeaderCell
                } else {
                    SemanticTag::TableDataCell
                };
                let mut ly = cur_y + pad_y;
                for line in &shaped {
                    self.emit_line_at(line, cx + pad_x, ly, &cell_tag);
                    ly += line.line_height_pt;
                }
            }
            cur_y += row_h;
        }

        let items: Vec<TaggedDrawItem> = self.current.items.drain(before_items..).collect();
        if items.is_empty() || cur_y <= 0.0 {
            return None;
        }
        Some(EmbeddedStrip {
            line_idx,
            width_pt: table_w + 4.0,
            height_pt: cur_y,
            items,
        })
    }

    fn paint_pair(
        &mut self,
        pair: &Pair,
        range: std::ops::Range<usize>,
        top: f32,
        half: f32,
        repeated: bool,
    ) {
        let width = 2. * PAD + pair.pitches[range.clone()].iter().sum::<f32>();
        let right = self.current.cursor_x;
        let half = 2. * half / pair.cells.len() as f32;
        for (
            side,
            Cell {
                lines,
                langs,
                segments,
                extras,
            },
        ) in pair.cells.iter().enumerate()
        {
            let offset = top + side as f32 * half;
            let y = self.current.vertical_top() + offset;
            let mut rule = |x1, y1, x2, y2| {
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Line {
                        x1,
                        y1,
                        x2,
                        y2,
                        color: PaintColor::Rgba(ColorRgba::BLACK),
                        width_pt: 0.5,
                    },
                })
            };
            if pair.continuous && pair.cells.len() == 2 {
                rule(right - width, y, right, y);
                if side == 1 {
                    rule(right - width, y + half, right, y + half);
                }
            } else {
                for idx in segments.iter().skip(1).map(|(lines, _)| lines.start) {
                    if idx > range.start && idx < range.end {
                        let x = right - PAD - pair.pitches[range.start..idx].iter().sum::<f32>();
                        rule(x, y, x, y + half);
                    }
                }
                self.current.items.push(TaggedDrawItem {
                    tag: SemanticTag::Artifact,
                    item: DrawItem::Rect {
                        rect: RectPt {
                            x: right - width,
                            y: self.current.vertical_top() + offset,
                            w: width,
                            h: half,
                        },
                        fill: None,
                        stroke: Some((PaintColor::Rgba(ColorRgba::BLACK), 0.5)),
                    },
                });
            }
            self.current.cursor_x = right - PAD;
            for (lines_range, cell) in segments {
                let start = lines_range.start.max(range.start);
                let end = lines_range.end.min(range.end);
                if start < end {
                    let tag = SemanticTag::StructuredTableCell(TableCellTag { repeated, ..*cell });
                    let fragment = &lines[start..end];
                    let has_extra = extras.iter().any(|e| lines_range.contains(&e.line_idx));
                    if start == lines_range.start
                        && !has_extra
                        && lines[lines_range.clone()]
                            .iter()
                            .all(|line| line.runs.is_empty())
                    {
                        self.current.items.push(TaggedDrawItem {
                            tag: tag.clone(),
                            item: DrawItem::Rect {
                                rect: RectPt {
                                    x: self.current.cursor_x,
                                    y: y + PAD,
                                    w: 0.0,
                                    h: 0.0,
                                },
                                fill: None,
                                stroke: None,
                            },
                        });
                    }
                    self.emit_vertical_lines_paginated(
                        fragment,
                        Some(&langs[start..end]),
                        None,
                        &tag,
                        offset + PAD,
                    );
                }
            }
            let inner_h = (half - 2.0 * PAD).max(1.0);
            for strip in extras {
                if range.contains(&strip.line_idx) {
                    let x_right = right
                        - PAD
                        - pair.pitches[range.start..strip.line_idx]
                            .iter()
                            .sum::<f32>();
                    let strip_pitch = pair.pitches[strip.line_idx];
                    let dx =
                        x_right - strip_pitch + ((strip_pitch - strip.width_pt) * 0.5).max(0.0);
                    let dy = y + PAD + ((inner_h - strip.height_pt) * 0.5).max(0.0);
                    let mut shifted = strip.items.clone();
                    shift_draw_items_xy(&mut shifted, dx, dy);
                    self.current.items.extend(shifted);
                }
            }
        }
        self.current.cursor_x = right - width;
        self.current.has_content = true;
    }

    fn comparison_content(&self, id: BoxId) -> bool {
        self.comparison_content_depth(id, 0)
    }

    fn comparison_content_depth(&self, id: BoxId, depth: usize) -> bool {
        if depth >= crate::layout::MAX_LAYOUT_DEPTH {
            return false;
        }
        let parent = self.tree.get(id);
        parent.children.iter().all(|&child| {
            let b = self.tree.get(child);
            match b.kind {
                // Footnotes, replaced elements (images/SVG/MathML), and nested tables are
                // natively handled inside vertical comparison cells.
                BoxKind::Footnote | BoxKind::Replaced(_) => true,
                BoxKind::Table => matches!(
                    parent.kind,
                    BoxKind::TableCell { .. } | BoxKind::Block | BoxKind::AnonymousBlock
                ),
                _ => {
                    (!b.kind.is_block_level()
                        || (matches!(parent.kind, BoxKind::TableCell { .. })
                            && (matches!(b.tag.as_deref(), Some("p" | "figure" | "div"))
                                || matches!(b.kind, BoxKind::AnonymousBlock))))
                        && self.comparison_content_depth(child, depth + 1)
                }
            }
        })
    }
}
