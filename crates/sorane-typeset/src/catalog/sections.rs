// SPDX-License-Identifier: MIT OR Apache-2.0

//! Section paginators (`Grid` and `VariantGroups`) for [`super::CatalogDocument`].

use std::collections::BTreeMap;

use crate::{
    css::values::PageSize,
    font::ShapingSession,
    inline::PaintColor,
    layout::{
        AnchorTarget, DrawItem, OutlineEntry, PageFragment, PathCommand, RectPt, SemanticTag,
        TaggedDrawItem,
    },
    style::PhysicalEdges,
};

use super::{
    COLOR_ACCENT, COLOR_ACCENT_BG, COLOR_BORDER, COLOR_GUIDE, COLOR_INK, COLOR_MUTED,
    CatalogDocument, CatalogEntry, CatalogTone, VariantGroup,
    text::{
        CatalogCanvas, CatalogFontMatcher, ChromeSpec, TextRole, TextStyle, measure_mixed_text,
        new_page, push_line, push_rect,
    },
};

pub(super) struct CatalogPageGeometry {
    pub(super) page_size: PageSize,
    pub(super) margins: PhysicalEdges<f32>,
    pub(super) body_top: f32,
    pub(super) body_left: f32,
    pub(super) body_w: f32,
    pub(super) body_h: f32,
    pub(super) total_sections: usize,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paginate_grid_section(
    doc: &CatalogDocument,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    geom: &CatalogPageGeometry,
    sec_idx: usize,
    section_start_page: usize,
    title: &str,
    thumb_label: &str,
    columns: Option<usize>,
    rows: Option<usize>,
    entries: &[CatalogEntry],
    pages: &mut Vec<PageFragment>,
    outlines: &mut Vec<OutlineEntry>,
    anchors: &mut BTreeMap<String, AnchorTarget>,
) {
    let page_size = geom.page_size;
    let margins = geom.margins;
    let body_top = geom.body_top;
    let body_left = geom.body_left;
    let body_w = geom.body_w;
    let body_h = geom.body_h;
    let total_sections = geom.total_sections;
    outlines.push(OutlineEntry {
        level: 1,
        title: title.to_owned(),
        page_index: section_start_page,
        y_pt: margins.top,
        html_id: Some(format!("sec-{sec_idx}")),
        open: None,
    });
    let cols = columns.unwrap_or(doc.page.columns).max(1);
    let rws = rows.unwrap_or(doc.page.rows).max(1);
    let per_page = cols * rws;
    let cell_w = body_w / cols as f32;
    let cell_h = body_h / rws as f32;
    let header_h = (cell_h * 0.165).clamp(10.0, 12.5);
    let footer_h = (cell_h * 0.30).clamp(18.0, 23.0);
    let glyph_box_h = (cell_h - header_h - footer_h).max(20.0);
    let glyph_fs = doc
        .typography
        .glyph_size_pt
        .min(glyph_box_h * 0.72)
        .min(cell_w * 0.62);

    for chunk in entries.chunks(per_page) {
        let page_num = pages.len() + 1;
        let mut items = Vec::with_capacity(chunk.len() * 8 + 16);
        let first_id = chunk.first().map(|e| e.id.as_str()).unwrap_or("");
        let last_id = chunk.last().map(|e| e.id.as_str()).unwrap_or("");
        let range = if !first_id.is_empty() && first_id != last_id {
            format!("{first_id} – {last_id}")
        } else {
            first_id.to_owned()
        };

        CatalogCanvas::new(&mut items, matcher, session).draw_chrome(&ChromeSpec {
            page_size,
            margins,
            section_title: title,
            range_label: &range,
            thumb_label,
            thumb_slot: sec_idx,
            total_sections,
            page_num,
        });

        // 1. Cell fills + header bands
        for (i, entry) in chunk.iter().enumerate() {
            let r = i / cols;
            let c = i % cols;
            let x = body_left + c as f32 * cell_w;
            let y = body_top + r as f32 * cell_h;
            if entry.tone != CatalogTone::Default {
                push_rect(
                    &mut items,
                    RectPt {
                        x,
                        y,
                        w: cell_w,
                        h: cell_h,
                    },
                    Some(entry.tone.card_bg()),
                    None,
                );
            }
            push_rect(
                &mut items,
                RectPt {
                    x,
                    y,
                    w: cell_w,
                    h: header_h,
                },
                Some(entry.tone.header_band_bg()),
                None,
            );
        }

        // 2. Single batched path for subtle center crosshairs inside occupied glyph boxes
        let mut guide_cmds = Vec::with_capacity(chunk.len() * 4);
        for i in 0..chunk.len() {
            let r = i / cols;
            let c = i % cols;
            let gx = body_left + c as f32 * cell_w;
            let gy = body_top + r as f32 * cell_h + header_h;
            let cx = gx + cell_w * 0.5;
            let cy = gy + glyph_box_h * 0.5;
            let pad = 6.0;
            guide_cmds.push(PathCommand::MoveTo { x: gx + pad, y: cy });
            guide_cmds.push(PathCommand::LineTo {
                x: gx + cell_w - pad,
                y: cy,
            });
            guide_cmds.push(PathCommand::MoveTo { x: cx, y: gy + 3.0 });
            guide_cmds.push(PathCommand::LineTo {
                x: cx,
                y: gy + glyph_box_h - 3.0,
            });
        }
        if !guide_cmds.is_empty() {
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::Path {
                    commands: guide_cmds,
                    fill: None,
                    stroke: Some((PaintColor::Rgba(COLOR_GUIDE), 0.3)),
                },
            });
        }

        // 3. Single batched path for all internal grid rules + crisp outer border
        let rows_used = chunk.len().div_ceil(cols);
        let used_h = rows_used as f32 * cell_h;
        let mut rule_cmds = Vec::with_capacity((cols + rows_used + 2) * 2);
        for c in 1..cols {
            let x = body_left + c as f32 * cell_w;
            rule_cmds.push(PathCommand::MoveTo { x, y: body_top });
            rule_cmds.push(PathCommand::LineTo {
                x,
                y: body_top + used_h,
            });
        }
        for r in 1..rows_used {
            let y = body_top + r as f32 * cell_h;
            rule_cmds.push(PathCommand::MoveTo { x: body_left, y });
            rule_cmds.push(PathCommand::LineTo {
                x: body_left + body_w,
                y,
            });
        }
        // Header band separator hairlines
        for r in 0..rows_used {
            let y = body_top + r as f32 * cell_h + header_h;
            rule_cmds.push(PathCommand::MoveTo { x: body_left, y });
            rule_cmds.push(PathCommand::LineTo {
                x: body_left + body_w,
                y,
            });
        }
        if !rule_cmds.is_empty() {
            items.push(TaggedDrawItem {
                tag: SemanticTag::Artifact,
                item: DrawItem::Path {
                    commands: rule_cmds,
                    fill: None,
                    stroke: Some((PaintColor::Rgba(COLOR_BORDER), 0.4)),
                },
            });
        }
        push_rect(
            &mut items,
            RectPt {
                x: body_left,
                y: body_top,
                w: body_w,
                h: used_h,
            },
            None,
            Some((COLOR_ACCENT, 0.75)),
        );

        // 4. Card text & large specimen glyphs
        for (i, entry) in chunk.iter().enumerate() {
            let r = i / cols;
            let c = i % cols;
            let x = body_left + c as f32 * cell_w;
            let y = body_top + r as f32 * cell_h;

            if !entry.id.is_empty() {
                anchors.entry(entry.id.clone()).or_insert(AnchorTarget {
                    page_index: page_num - 1,
                    display_page_number: page_num,
                    y_pt: y,
                });
            }
            if let Some(ref label) = entry.outline_marker {
                outlines.push(OutlineEntry {
                    level: 2,
                    title: label.clone(),
                    page_index: page_num - 1,
                    y_pt: y,
                    html_id: (!entry.id.is_empty()).then(|| entry.id.clone()),
                    open: None,
                });
            }

            CatalogCanvas::new(&mut items, matcher, session).draw_text(
                SemanticTag::Paragraph,
                TextStyle::new(TextRole::UiBold, 4.9, COLOR_INK),
                &entry.id,
                (x + 2.8, y + header_h - 3.0),
            );
            if !entry.badge.is_empty() {
                CatalogCanvas::new(&mut items, matcher, session).draw_text_right(
                    SemanticTag::Paragraph,
                    TextStyle::new(TextRole::UiBold, 4.5, entry.tone.badge_color()),
                    &entry.badge,
                    (x + cell_w - 2.6, y + header_h - 3.0),
                );
            }
            CatalogCanvas::new(&mut items, matcher, session).draw_glyph_centered_in_box(
                &entry.glyph,
                RectPt {
                    x,
                    y: y + header_h,
                    w: cell_w,
                    h: glyph_box_h,
                },
                glyph_fs,
                COLOR_INK,
                None,
            );
            let fy = y + header_h + glyph_box_h;
            let cp_y = if entry.sub_line.is_empty() {
                fy + footer_h * 0.56
            } else {
                fy + footer_h * 0.42
            };
            CatalogCanvas::new(&mut items, matcher, session).draw_text_centered_fit(
                SemanticTag::Paragraph,
                TextStyle::new(TextRole::Mono, 4.55, COLOR_INK),
                &entry.codepoint,
                (x + cell_w * 0.5, cp_y),
                cell_w - 4.0,
                None,
            );
            if !entry.sub_line.is_empty() {
                let sub_href = entry.group_key.as_ref().map(|gk| format!("#group-{gk}"));
                CatalogCanvas::new(&mut items, matcher, session).draw_text_centered_fit(
                    SemanticTag::Paragraph,
                    TextStyle::new(TextRole::Ui, 4.55, COLOR_MUTED),
                    &entry.sub_line,
                    (x + cell_w * 0.5, fy + footer_h * 0.80),
                    cell_w - 4.0,
                    sub_href.as_deref(),
                );
            }
        }

        pages.push(new_page(page_num, page_size, margins, items));
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paginate_variant_groups_section(
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    geom: &CatalogPageGeometry,
    sec_idx: usize,
    section_start_page: usize,
    title: &str,
    thumb_label: &str,
    chips_per_row: Option<usize>,
    compact_columns: bool,
    groups: &[VariantGroup],
    pages: &mut Vec<PageFragment>,
    outlines: &mut Vec<OutlineEntry>,
    anchors: &mut BTreeMap<String, AnchorTarget>,
) {
    let page_size = geom.page_size;
    let margins = geom.margins;
    let body_top = geom.body_top;
    let body_left = geom.body_left;
    let body_w = geom.body_w;
    let body_h = geom.body_h;
    let total_sections = geom.total_sections;
    outlines.push(OutlineEntry {
        level: 1,
        title: title.to_owned(),
        page_index: section_start_page,
        y_pt: margins.top,
        html_id: Some(format!("sec-{sec_idx}")),
        open: None,
    });
    let cpr = chips_per_row.unwrap_or(8).max(1);
    let chip_gap = 3.2_f32;
    let chip_w = (body_w - chip_gap * (cpr - 1) as f32) / cpr as f32;
    let chip_h = 52.0_f32;
    let band_h = 22.0_f32;
    let group_gap = 12.0_f32;

    let mut cur_items: Vec<TaggedDrawItem> = Vec::new();
    let mut cur_y = body_top;
    let mut page_first_head = String::new();
    let mut page_last_head = String::new();

    let flush_page = |pages: &mut Vec<PageFragment>,
                      cur_items: &mut Vec<TaggedDrawItem>,
                      first: &mut String,
                      last: &mut String,
                      session: &mut ShapingSession<'_>| {
        if cur_items.is_empty() {
            return;
        }
        let page_num = pages.len() + 1;
        let range = if !first.is_empty() && first != last {
            format!("{first} … {last}")
        } else {
            first.clone()
        };
        let mut final_items = Vec::with_capacity(cur_items.len() + 16);
        CatalogCanvas::new(&mut final_items, matcher, session).draw_chrome(&ChromeSpec {
            page_size,
            margins,
            section_title: title,
            range_label: &range,
            thumb_label,
            thumb_slot: sec_idx,
            total_sections,
            page_num,
        });
        final_items.append(cur_items);
        pages.push(new_page(page_num, page_size, margins, final_items));
        first.clear();
        last.clear();
    };

    let draw_band = |items: &mut Vec<TaggedDrawItem>,
                     y: f32,
                     g: &VariantGroup,
                     cont: bool,
                     session: &mut ShapingSession<'_>| {
        push_rect(
            items,
            RectPt {
                x: body_left,
                y,
                w: body_w,
                h: band_h,
            },
            Some(COLOR_ACCENT_BG),
            None,
        );
        push_rect(
            items,
            RectPt {
                x: body_left,
                y,
                w: 3.0,
                h: band_h,
            },
            Some(COLOR_ACCENT),
            None,
        );
        push_line(
            items,
            body_left,
            y + band_h,
            body_left + body_w,
            y + band_h,
            COLOR_ACCENT,
            0.6,
        );
        let gx_adv = CatalogCanvas::new(items, matcher, session).draw_text(
            SemanticTag::Heading(2),
            TextStyle::new(TextRole::Glyph, 14.0, COLOR_INK),
            &g.head_glyph,
            (body_left + 8.0, y + band_h - 5.5),
        );
        let mut cx = body_left + 8.0 + gx_adv + 7.0;
        let cp_adv = CatalogCanvas::new(items, matcher, session).draw_text(
            SemanticTag::Paragraph,
            TextStyle::new(TextRole::Mono, 7.5, COLOR_ACCENT),
            &g.head_codepoint,
            (cx, y + band_h - 7.0),
        );
        cx += cp_adv + 7.0;
        let lbl = if cont {
            format!("{}（承前）", g.head_label)
        } else {
            g.head_label.clone()
        };
        if !lbl.is_empty() {
            CatalogCanvas::new(items, matcher, session).draw_text(
                SemanticTag::Paragraph,
                TextStyle::new(TextRole::UiBold, 7.2, COLOR_MUTED),
                &lbl,
                (cx, y + band_h - 7.0),
            );
        }
        let right_text = if g.note.is_empty() {
            format!("{} 字", g.members.len())
        } else {
            format!("{}　|　{} 字", g.note, g.members.len())
        };
        CatalogCanvas::new(items, matcher, session).draw_text_right(
            SemanticTag::Paragraph,
            TextStyle::new(TextRole::Ui, 6.8, COLOR_MUTED),
            &right_text,
            (body_left + body_w - 7.0, y + band_h - 7.0),
        );
    };

    let compact_band_h = 20.0_f32;
    let compact_chip_gap_top = 3.5_f32;
    let compact_chip_h = 50.0_f32;
    let compact_row_h = compact_band_h + compact_chip_gap_top + compact_chip_h;
    let compact_row_gap = 9.0_f32;
    let mut compact_buf: Vec<&VariantGroup> = Vec::new();
    let mut compact_lanes: usize = 0;

    let flush_compact_row = |pages: &mut Vec<PageFragment>,
                             cur_items: &mut Vec<TaggedDrawItem>,
                             cur_y: &mut f32,
                             first: &mut String,
                             last: &mut String,
                             anchors: &mut BTreeMap<String, AnchorTarget>,
                             outlines: &mut Vec<OutlineEntry>,
                             buf: &mut Vec<&VariantGroup>,
                             lanes: usize,
                             session: &mut ShapingSession<'_>| {
        if buf.is_empty() || lanes == 0 {
            return;
        }
        if *cur_y + compact_row_h > body_top + body_h && !cur_items.is_empty() {
            flush_page(pages, cur_items, first, last, session);
            *cur_y = body_top;
        }
        let col_gap = if lanes == 3 { 8.0_f32 } else { 10.0_f32 };
        let slot_w = (body_w - col_gap * (lanes - 1) as f32) / lanes as f32;
        let row_y = *cur_y;
        let page_idx = pages.len();

        for (slot_idx, g) in buf.iter().enumerate() {
            let sx = body_left + slot_idx as f32 * (slot_w + col_gap);
            let group_anchor = format!("group-{}", g.head_codepoint);
            anchors.entry(group_anchor.clone()).or_insert(AnchorTarget {
                page_index: page_idx,
                display_page_number: page_idx + 1,
                y_pt: row_y,
            });
            if let Some(ref label) = g.outline_marker {
                outlines.push(OutlineEntry {
                    level: 2,
                    title: label.clone(),
                    page_index: page_idx,
                    y_pt: row_y,
                    html_id: Some(group_anchor),
                    open: None,
                });
            }
            if first.is_empty() {
                *first = g.head_glyph.clone();
            }
            *last = g.head_glyph.clone();

            // Compact group header band
            push_rect(
                cur_items,
                RectPt {
                    x: sx,
                    y: row_y,
                    w: slot_w,
                    h: compact_band_h,
                },
                Some(COLOR_ACCENT_BG),
                None,
            );
            push_rect(
                cur_items,
                RectPt {
                    x: sx,
                    y: row_y,
                    w: 2.5,
                    h: compact_band_h,
                },
                Some(COLOR_ACCENT),
                None,
            );
            push_line(
                cur_items,
                sx,
                row_y + compact_band_h,
                sx + slot_w,
                row_y + compact_band_h,
                COLOR_ACCENT,
                0.5,
            );
            let gx_adv = CatalogCanvas::new(cur_items, matcher, session).draw_text(
                SemanticTag::Heading(2),
                TextStyle::new(TextRole::Glyph, 13.0, COLOR_INK),
                &g.head_glyph,
                (sx + 6.0, row_y + compact_band_h - 5.0),
            );
            let mut hx = sx + 6.0 + gx_adv + 5.0;
            let cp_adv = CatalogCanvas::new(cur_items, matcher, session).draw_text(
                SemanticTag::Paragraph,
                TextStyle::new(TextRole::Mono, 6.8, COLOR_ACCENT),
                &g.head_codepoint,
                (hx, row_y + compact_band_h - 6.3),
            );
            hx += cp_adv + 5.0;
            if !g.head_label.is_empty() {
                let lbl_adv = CatalogCanvas::new(cur_items, matcher, session).draw_text(
                    SemanticTag::Paragraph,
                    TextStyle::new(TextRole::UiBold, 6.4, COLOR_MUTED),
                    &g.head_label,
                    (hx, row_y + compact_band_h - 6.3),
                );
                hx += lbl_adv;
            }
            let short_right = format!("{}字", g.members.len());
            let right_text = if lanes == 2 && !g.note.is_empty() {
                let full_right = format!("{} | {}字", g.note, g.members.len());
                let full_w = measure_mixed_text(matcher, session, TextRole::Ui, &full_right, 6.2);
                if hx + 6.0 + full_w <= sx + slot_w - 5.0 {
                    full_right
                } else {
                    short_right
                }
            } else {
                short_right
            };
            CatalogCanvas::new(cur_items, matcher, session).draw_text_right(
                SemanticTag::Paragraph,
                TextStyle::new(TextRole::Ui, 6.2, COLOR_MUTED),
                &right_text,
                (sx + slot_w - 5.0, row_y + compact_band_h - 6.3),
            );

            // Compact chip row inside slot
            let chip_gap_c = 2.0_f32;
            let chips_fit = if lanes == 3 {
                3
            } else {
                g.members.len().max(4)
            };
            let cc_w = (slot_w - chip_gap_c * (chips_fit - 1) as f32) / chips_fit as f32;
            let g_fs = if lanes == 3 {
                17.5_f32
            } else if chips_fit >= 5 {
                17.0_f32
            } else {
                18.5_f32
            };
            let cy = row_y + compact_band_h + compact_chip_gap_top;
            for (c, member) in g.members.iter().enumerate() {
                let cx = sx + c as f32 * (cc_w + chip_gap_c);
                push_rect(
                    cur_items,
                    RectPt {
                        x: cx,
                        y: cy,
                        w: cc_w,
                        h: compact_chip_h,
                    },
                    Some(member.tone.card_bg()),
                    Some((COLOR_BORDER, 0.45)),
                );
                push_rect(
                    cur_items,
                    RectPt {
                        x: cx,
                        y: cy,
                        w: cc_w,
                        h: 9.0,
                    },
                    Some(member.tone.header_band_bg()),
                    None,
                );
                CatalogCanvas::new(cur_items, matcher, session).draw_text_fit(
                    SemanticTag::Paragraph,
                    TextStyle::new(TextRole::UiBold, 4.1, COLOR_INK),
                    &member.id,
                    (cx + 2.0, cy + 6.7),
                    cc_w * 0.56,
                );
                if !member.tag.is_empty() {
                    CatalogCanvas::new(cur_items, matcher, session).draw_text_right_fit(
                        SemanticTag::Paragraph,
                        TextStyle::new(TextRole::UiBold, 3.8, member.tone.badge_color()),
                        &member.tag,
                        (cx + cc_w - 1.8, cy + 6.7),
                        cc_w * 0.38,
                    );
                }
                let chip_href = member
                    .href
                    .clone()
                    .or_else(|| (!member.id.is_empty()).then(|| format!("#{}", member.id)));
                CatalogCanvas::new(cur_items, matcher, session).draw_glyph_centered_in_box(
                    &member.glyph,
                    RectPt {
                        x: cx,
                        y: cy + 9.0,
                        w: cc_w,
                        h: 29.0,
                    },
                    g_fs,
                    COLOR_INK,
                    chip_href.as_deref(),
                );
                CatalogCanvas::new(cur_items, matcher, session).draw_text_centered_fit(
                    SemanticTag::Paragraph,
                    TextStyle::new(TextRole::Mono, 4.0, COLOR_MUTED),
                    &member.codepoint,
                    (cx + cc_w * 0.5, cy + compact_chip_h - 3.8),
                    cc_w - 3.5,
                    None,
                );
            }
        }

        *cur_y += compact_row_h + compact_row_gap;
        buf.clear();
    };

    for group in groups {
        let lanes = if compact_columns {
            if group.members.len() <= 3 {
                3
            } else if group.members.len() <= 5 {
                2
            } else {
                1
            }
        } else {
            1
        };

        if lanes > 1 {
            if !compact_buf.is_empty()
                && (compact_lanes != lanes
                    || group.outline_marker.is_some()
                    || compact_buf.len() >= compact_lanes)
            {
                flush_compact_row(
                    pages,
                    &mut cur_items,
                    &mut cur_y,
                    &mut page_first_head,
                    &mut page_last_head,
                    anchors,
                    outlines,
                    &mut compact_buf,
                    compact_lanes,
                    session,
                );
            }
            compact_lanes = lanes;
            compact_buf.push(group);
            if compact_buf.len() >= compact_lanes {
                flush_compact_row(
                    pages,
                    &mut cur_items,
                    &mut cur_y,
                    &mut page_first_head,
                    &mut page_last_head,
                    anchors,
                    outlines,
                    &mut compact_buf,
                    compact_lanes,
                    session,
                );
            }
            continue;
        }

        if !compact_buf.is_empty() {
            flush_compact_row(
                pages,
                &mut cur_items,
                &mut cur_y,
                &mut page_first_head,
                &mut page_last_head,
                anchors,
                outlines,
                &mut compact_buf,
                compact_lanes,
                session,
            );
        }

        let min_needed = band_h + 4.0 + chip_h;
        if cur_y + min_needed > body_top + body_h && !cur_items.is_empty() {
            flush_page(
                pages,
                &mut cur_items,
                &mut page_first_head,
                &mut page_last_head,
                session,
            );
            cur_y = body_top;
        }
        let group_anchor = format!("group-{}", group.head_codepoint);
        anchors.entry(group_anchor.clone()).or_insert(AnchorTarget {
            page_index: pages.len(),
            display_page_number: pages.len() + 1,
            y_pt: cur_y,
        });
        if let Some(ref label) = group.outline_marker {
            outlines.push(OutlineEntry {
                level: 2,
                title: label.clone(),
                page_index: pages.len(),
                y_pt: cur_y,
                html_id: Some(group_anchor),
                open: None,
            });
        }
        if page_first_head.is_empty() {
            page_first_head = group.head_glyph.clone();
        }
        page_last_head = group.head_glyph.clone();
        draw_band(&mut cur_items, cur_y, group, false, session);
        cur_y += band_h + 4.0;

        for row_members in group.members.chunks(cpr) {
            if cur_y + chip_h > body_top + body_h && !cur_items.is_empty() {
                flush_page(
                    pages,
                    &mut cur_items,
                    &mut page_first_head,
                    &mut page_last_head,
                    session,
                );
                cur_y = body_top;
                page_first_head = group.head_glyph.clone();
                page_last_head = group.head_glyph.clone();
                draw_band(&mut cur_items, cur_y, group, true, session);
                cur_y += band_h + 4.0;
            }
            for (c, member) in row_members.iter().enumerate() {
                let cx = body_left + c as f32 * (chip_w + chip_gap);
                let cy = cur_y;
                push_rect(
                    &mut cur_items,
                    RectPt {
                        x: cx,
                        y: cy,
                        w: chip_w,
                        h: chip_h,
                    },
                    Some(member.tone.card_bg()),
                    Some((COLOR_BORDER, 0.45)),
                );
                push_rect(
                    &mut cur_items,
                    RectPt {
                        x: cx,
                        y: cy,
                        w: chip_w,
                        h: 9.5,
                    },
                    Some(member.tone.header_band_bg()),
                    None,
                );
                CatalogCanvas::new(&mut cur_items, matcher, session).draw_text(
                    SemanticTag::Paragraph,
                    TextStyle::new(TextRole::UiBold, 4.5, COLOR_INK),
                    &member.id,
                    (cx + 2.5, cy + 7.1),
                );
                if !member.tag.is_empty() {
                    CatalogCanvas::new(&mut cur_items, matcher, session).draw_text_right(
                        SemanticTag::Paragraph,
                        TextStyle::new(TextRole::UiBold, 4.2, member.tone.badge_color()),
                        &member.tag,
                        (cx + chip_w - 2.3, cy + 7.1),
                    );
                }
                let chip_href = member
                    .href
                    .clone()
                    .or_else(|| (!member.id.is_empty()).then(|| format!("#{}", member.id)));
                CatalogCanvas::new(&mut cur_items, matcher, session).draw_glyph_centered_in_box(
                    &member.glyph,
                    RectPt {
                        x: cx,
                        y: cy + 9.5,
                        w: chip_w,
                        h: 30.0,
                    },
                    19.0,
                    COLOR_INK,
                    chip_href.as_deref(),
                );
                CatalogCanvas::new(&mut cur_items, matcher, session).draw_text_centered_fit(
                    SemanticTag::Paragraph,
                    TextStyle::new(TextRole::Mono, 4.3, COLOR_MUTED),
                    &member.codepoint,
                    (cx + chip_w * 0.5, cy + chip_h - 4.2),
                    chip_w - 4.0,
                    None,
                );
            }
            cur_y += chip_h + chip_gap;
        }
        cur_y += group_gap;
    }
    if !compact_buf.is_empty() {
        flush_compact_row(
            pages,
            &mut cur_items,
            &mut cur_y,
            &mut page_first_head,
            &mut page_last_head,
            anchors,
            outlines,
            &mut compact_buf,
            compact_lanes,
            session,
        );
    }
    flush_page(
        pages,
        &mut cur_items,
        &mut page_first_head,
        &mut page_last_head,
        session,
    );
}
