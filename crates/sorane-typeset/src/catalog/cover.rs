// SPDX-License-Identifier: MIT OR Apache-2.0

//! Title / cover page builder for [`super::CatalogDocument`].

use crate::{
    css::values::PageSize,
    font::ShapingSession,
    layout::{PageFragment, RectPt, SemanticTag},
    style::PhysicalEdges,
};

use super::{
    COLOR_ACCENT, COLOR_ACCENT_BG, COLOR_BORDER, COLOR_FAINT, COLOR_GOLD, COLOR_GOLD_BG, COLOR_INK,
    COLOR_MUTED, CatalogDocument, CatalogSection, CatalogTone,
    text::{
        CatalogFontMatcher, TextRole, draw_glyph_centered_in_box, draw_text, draw_text_centered,
        draw_text_linked, draw_text_right, new_page, push_line, push_rect, wrap_text_to_width,
    },
};

pub(super) fn build_cover_page(
    doc: &CatalogDocument,
    matcher: &CatalogFontMatcher<'_>,
    session: &mut ShapingSession<'_>,
    page_size: PageSize,
    margins: PhysicalEdges<f32>,
) -> PageFragment {
    let mut items = Vec::new();
    let w = page_size.width_pt;
    let h = page_size.height_pt;
    let content_x = margins.left + 12.0;
    let content_w = w - margins.left - margins.right - 24.0;

    // Deep indigo top band
    push_rect(
        items.as_mut(),
        RectPt {
            x: 0.0,
            y: 0.0,
            w,
            h: 22.0,
        },
        Some(COLOR_ACCENT),
        None,
    );
    // Thin warm-gold accent bar
    push_rect(
        items.as_mut(),
        RectPt {
            x: 0.0,
            y: 22.0,
            w,
            h: 3.0,
        },
        Some(COLOR_GOLD),
        None,
    );

    // Kicker
    draw_text(
        &mut items,
        matcher,
        session,
        SemanticTag::Paragraph,
        TextRole::UiBold,
        "REPERTOIRE & VARIANT SPECIMEN CATALOG",
        content_x,
        78.0,
        8.5,
        COLOR_GOLD,
    );

    // Title (width-measured, word-aware wrapping honoring explicit newlines)
    let mut ty = 114.0;
    for chunk in wrap_text_to_width(
        matcher,
        session,
        TextRole::UiBold,
        &doc.title,
        23.0,
        content_w,
    ) {
        draw_text(
            &mut items,
            matcher,
            session,
            SemanticTag::Heading(1),
            TextRole::UiBold,
            &chunk,
            content_x,
            ty,
            23.0,
            COLOR_ACCENT,
        );
        ty += 33.0;
    }

    if !doc.subtitle.is_empty() {
        for chunk in wrap_text_to_width(
            matcher,
            session,
            TextRole::Ui,
            &doc.subtitle,
            10.5,
            content_w,
        ) {
            draw_text(
                &mut items,
                matcher,
                session,
                SemanticTag::Paragraph,
                TextRole::Ui,
                &chunk,
                content_x,
                ty + 4.0,
                10.5,
                COLOR_MUTED,
            );
            ty += 16.0;
        }
        ty += 6.0;
    }

    if !doc.edition.is_empty() {
        draw_text(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::Mono,
            &doc.edition,
            content_x,
            ty + 8.0,
            8.5,
            COLOR_FAINT,
        );
        ty += 20.0;
    }

    push_line(
        &mut items,
        content_x,
        ty + 14.0,
        content_x + content_w,
        ty + 14.0,
        COLOR_ACCENT,
        1.0,
    );

    // Decorative specimen showcase strip (first 6 available glyphs from sections)
    let mut showcase: Vec<(&str, &str, CatalogTone)> = Vec::new();
    for sec in &doc.sections {
        if showcase.len() >= 6 {
            break;
        }
        match sec {
            CatalogSection::Grid { entries, .. } => {
                for e in entries.iter().take(2) {
                    if showcase.len() < 6 {
                        showcase.push((&e.glyph, &e.id, e.tone));
                    }
                }
            }
            CatalogSection::VariantGroups { groups, .. } => {
                for g in groups.iter().take(2) {
                    if showcase.len() < 6 {
                        showcase.push((&g.head_glyph, &g.head_codepoint, CatalogTone::Default));
                    }
                }
            }
        }
    }
    if !showcase.is_empty() {
        let strip_y = ty + 38.0;
        let gap = 10.0;
        let tile_w = (content_w - gap * (showcase.len() - 1) as f32) / showcase.len() as f32;
        let tile_h = 84.0;
        for (idx, (g, label, tone)) in showcase.iter().enumerate() {
            let tx = content_x + idx as f32 * (tile_w + gap);
            push_rect(
                &mut items,
                RectPt {
                    x: tx,
                    y: strip_y,
                    w: tile_w,
                    h: tile_h,
                },
                Some(tone.card_bg()),
                Some((COLOR_BORDER, 0.7)),
            );
            push_rect(
                &mut items,
                RectPt {
                    x: tx,
                    y: strip_y,
                    w: tile_w,
                    h: 13.0,
                },
                Some(tone.header_band_bg()),
                None,
            );
            draw_text_centered(
                &mut items,
                matcher,
                session,
                SemanticTag::Artifact,
                TextRole::Mono,
                label,
                tx + tile_w * 0.5,
                strip_y + 9.2,
                5.4,
                tone.badge_color(),
            );
            draw_glyph_centered_in_box(
                &mut items,
                matcher,
                session,
                g,
                tx,
                strip_y + 13.0,
                tile_w,
                tile_h - 13.0,
                32.0,
                COLOR_INK,
                None,
            );
        }
        ty = strip_y + tile_h + 24.0;
    } else {
        ty += 40.0;
    }

    // Section summary table (clickable internal links to each section start page)
    draw_text(
        &mut items,
        matcher,
        session,
        SemanticTag::Heading(2),
        TextRole::UiBold,
        "収録構成",
        content_x,
        ty + 12.0,
        10.5,
        COLOR_ACCENT,
    );
    let mut sy = ty + 24.0;
    push_line(
        &mut items,
        content_x,
        sy,
        content_x + content_w,
        sy,
        COLOR_ACCENT,
        0.7,
    );
    for (idx, sec) in doc.sections.iter().enumerate() {
        let (title, subtitle, count_str) = match sec {
            CatalogSection::Grid {
                title,
                subtitle,
                entries,
                ..
            } => (
                title.as_str(),
                subtitle.as_str(),
                format!("{} 字", entries.len()),
            ),
            CatalogSection::VariantGroups {
                title,
                subtitle,
                groups,
                ..
            } => {
                let total_members: usize = groups.iter().map(|g| g.members.len()).sum();
                (
                    title.as_str(),
                    subtitle.as_str(),
                    format!("{} グループ（計 {} 字）", groups.len(), total_members),
                )
            }
        };
        let row_h = if subtitle.is_empty() { 26.0 } else { 36.0 };
        if idx % 2 == 1 {
            push_rect(
                &mut items,
                RectPt {
                    x: content_x,
                    y: sy,
                    w: content_w,
                    h: row_h,
                },
                Some(COLOR_ACCENT_BG),
                None,
            );
        }
        let sec_href = format!("#sec-{idx}");
        draw_text_linked(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::UiBold,
            title,
            content_x + 8.0,
            sy + 15.0,
            9.0,
            COLOR_INK,
            Some(&sec_href),
        );
        draw_text_right(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::Ui,
            &count_str,
            content_x + content_w - 8.0,
            sy + 15.0,
            8.5,
            COLOR_ACCENT,
        );
        if !subtitle.is_empty() {
            draw_text(
                &mut items,
                matcher,
                session,
                SemanticTag::Paragraph,
                TextRole::Ui,
                subtitle,
                content_x + 8.0,
                sy + 28.0,
                7.2,
                COLOR_MUTED,
            );
        }
        sy += row_h;
        push_line(
            &mut items,
            content_x,
            sy,
            content_x + content_w,
            sy,
            COLOR_BORDER,
            0.4,
        );
    }

    // Legend row
    let ly = sy + 26.0;
    draw_text(
        &mut items,
        matcher,
        session,
        SemanticTag::Heading(2),
        TextRole::UiBold,
        "カード色凡例",
        content_x,
        ly,
        9.5,
        COLOR_ACCENT,
    );
    let legend = [
        (CatalogTone::Default, "基底 / 標準（MJ等）"),
        (CatalogTone::Ivs, "異体字セレクタ（IVS）"),
        (CatalogTone::Gj, "追加文字（GJ・暫定私用）"),
        (CatalogTone::Compat, "CJK互換漢字（正規化注意）"),
    ];
    let lw = content_w / legend.len() as f32;
    for (i, (tone, label)) in legend.iter().enumerate() {
        let lx = content_x + i as f32 * lw;
        push_rect(
            &mut items,
            RectPt {
                x: lx,
                y: ly + 10.0,
                w: 14.0,
                h: 11.0,
            },
            Some(tone.card_bg()),
            Some((COLOR_BORDER, 0.5)),
        );
        push_rect(
            &mut items,
            RectPt {
                x: lx,
                y: ly + 10.0,
                w: 14.0,
                h: 3.5,
            },
            Some(tone.header_band_bg()),
            None,
        );
        draw_text(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::Ui,
            label,
            lx + 19.0,
            ly + 18.5,
            6.8,
            COLOR_MUTED,
        );
    }

    // License / attribution note box near bottom
    if !doc.license_note.is_empty() {
        let lines = wrap_text_to_width(
            matcher,
            session,
            TextRole::Ui,
            &doc.license_note,
            6.8,
            (content_w - 20.0).max(40.0),
        );
        let box_h = 26.0 + lines.len() as f32 * 10.5;
        let box_y = h - margins.bottom - box_h - 14.0;
        push_rect(
            &mut items,
            RectPt {
                x: content_x,
                y: box_y,
                w: content_w,
                h: box_h,
            },
            Some(COLOR_GOLD_BG),
            Some((COLOR_GOLD, 0.6)),
        );
        draw_text(
            &mut items,
            matcher,
            session,
            SemanticTag::Paragraph,
            TextRole::UiBold,
            "出典・利用条件",
            content_x + 10.0,
            box_y + 13.0,
            7.5,
            COLOR_GOLD,
        );
        let mut ny = box_y + 25.0;
        for line in lines {
            draw_text(
                &mut items,
                matcher,
                session,
                SemanticTag::Paragraph,
                TextRole::Ui,
                &line,
                content_x + 10.0,
                ny,
                6.8,
                COLOR_MUTED,
            );
            ny += 10.5;
        }
    }

    new_page(1, page_size, margins, items)
}
