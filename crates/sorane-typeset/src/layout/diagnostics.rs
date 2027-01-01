// SPDX-License-Identifier: MIT OR Apache-2.0
//! Keep retry-sensitive findings in the paginator, inspect glyphs only on final pages.
use super::*;
use std::collections::BTreeSet;

impl Paginator<'_> {
    pub(super) fn finding(&mut self, code: &'static str, message: &str, error: bool) {
        let page = self.current.page_number;
        if self
            .diagnostics
            .iter()
            .rev()
            .take_while(|d| d.page == page)
            .any(|d| d.code == code)
        {
            return;
        }
        self.diagnostics.push(LayoutDiagnostic {
            page,
            code,
            severity: if error { "error" } else { "warning" },
            message: message.into(),
        });
    }
}

// Upright vertical runs advance along Y with no rotation. A horizontal island
// (for example a table or tate-chu-yoko) can share the same vertical page.
pub(crate) fn vertical_advance(rotation_deg: f32, glyphs: &[crate::font::ShapedGlyph]) -> bool {
    rotation_deg.abs() >= 0.5 || glyphs.iter().any(|g| g.y_advance_pt.abs() > f32::EPSILON)
}

/// Return bounding rectangles (`pt`, trim-relative) of non-artifact body items on `page`
/// that overflow the page's content box (right edge or bottom margin).
pub(crate) fn find_page_overflow_rects(page: &PageFragment) -> Vec<RectPt> {
    let content_left = page.margin_pt.left;
    let content_right = page.size.width_pt - page.margin_pt.right;
    let content_bottom = page.size.height_pt - page.margin_pt.bottom;
    let mut rects = Vec::new();
    for item in &page.items {
        if matches!(item.tag, SemanticTag::Artifact | SemanticTag::Footnote) {
            continue;
        }
        match &item.item {
            DrawItem::TextRun {
                x,
                baseline_y,
                font_size_pt,
                advance_pt,
                rotation_deg,
                glyphs,
                text,
                ..
            } => {
                if text.trim().is_empty() {
                    continue;
                }
                if !vertical_advance(*rotation_deg, glyphs) {
                    let right = x + advance_pt;
                    let h = (*font_size_pt * 1.15).max(4.0);
                    let top = baseline_y - *font_size_pt * 0.85;
                    let horiz_over = *x >= content_left - 2.0 && right > content_right + 2.0;
                    let vert_over = *baseline_y > content_bottom + 2.5;
                    if horiz_over || vert_over {
                        rects.push(RectPt {
                            x: *x,
                            y: top,
                            w: advance_pt.max(*font_size_pt * 0.5),
                            h,
                        });
                    }
                } else if *baseline_y + *advance_pt > content_bottom + 2.5 {
                    rects.push(RectPt {
                        x: *x - *font_size_pt * 0.5,
                        y: *baseline_y,
                        w: *font_size_pt * 1.1,
                        h: advance_pt.max(*font_size_pt * 0.5),
                    });
                }
            }
            DrawItem::RasterImage { rect, .. } | DrawItem::Svg { rect, .. } => {
                // Skip intentional full-bleed graphics when page bleed is active.
                let is_full_bleed = page.bleed_pt > 0.0
                    && (rect.x <= 0.5 || rect.x + rect.w >= page.size.width_pt - 0.5);
                if !is_full_bleed
                    && ((rect.x >= content_left - 2.0 && rect.x + rect.w > content_right + 2.0)
                        || rect.y + rect.h > content_bottom + 2.5)
                {
                    rects.push(*rect);
                }
            }
            _ => {}
        }
    }
    rects
}

pub(super) fn inspect(tree: &mut FragmentTree, fonts: &FontBundle) {
    for page in &tree.pages {
        let mut missing = BTreeSet::new();
        let mut variants = BTreeSet::new();
        let mut last_heading = false;
        let mut horiz_overflow_max_pt = 0.0_f32;
        let mut horiz_overflow_count = 0usize;
        let mut page_bottom_overflow_max_pt = 0.0_f32;
        let mut page_bottom_overflow_count = 0usize;
        let mut loose_justified_lines = 0usize;
        let mut loose_baseline_seen: Vec<i32> = Vec::new();
        let content_left = page.margin_pt.left;
        let content_right = page.size.width_pt - page.margin_pt.right;
        let content_bottom = page.size.height_pt - page.margin_pt.bottom;

        for item in &page.items {
            if !matches!(item.tag, SemanticTag::Artifact | SemanticTag::Footnote)
                && let DrawItem::RasterImage { rect, .. } | DrawItem::Svg { rect, .. } = &item.item
            {
                let is_full_bleed = page.bleed_pt > 0.0
                    && (rect.x <= 0.5 || rect.x + rect.w >= page.size.width_pt - 0.5);
                if !is_full_bleed && rect.y + rect.h > content_bottom + 2.5 {
                    page_bottom_overflow_count += 1;
                    page_bottom_overflow_max_pt =
                        page_bottom_overflow_max_pt.max(rect.y + rect.h - content_bottom);
                }
            }
            let DrawItem::TextRun {
                x,
                baseline_y,
                font_size_pt,
                advance_pt,
                rotation_deg,
                text,
                font_id,
                glyphs,
                ..
            } = &item.item
            else {
                continue;
            };
            if !matches!(item.tag, SemanticTag::Artifact | SemanticTag::Footnote)
                && !text.trim().is_empty()
            {
                last_heading = matches!(item.tag, SemanticTag::Heading(_));
                if !vertical_advance(*rotation_deg, glyphs) {
                    let right = x + advance_pt;
                    if *x >= content_left - 2.0 && right > content_right + 2.0 {
                        horiz_overflow_count += 1;
                        horiz_overflow_max_pt = horiz_overflow_max_pt.max(right - content_right);
                    }
                    if *baseline_y > content_bottom + 2.5 {
                        page_bottom_overflow_count += 1;
                        page_bottom_overflow_max_pt =
                            page_bottom_overflow_max_pt.max(*baseline_y - content_bottom);
                    }
                    if matches!(item.tag, SemanticTag::Paragraph | SemanticTag::ListBody)
                        && *font_size_pt >= 4.0
                    {
                        let loose_space_threshold = *font_size_pt * 1.15;
                        let has_loose_space = glyphs.iter().any(|g| {
                            g.x_advance_pt > loose_space_threshold
                                && text
                                    .get(g.cluster as usize..)
                                    .and_then(|s| s.chars().next())
                                    == Some(' ')
                        });
                        if has_loose_space {
                            let bucket = (*baseline_y * 2.0).round() as i32;
                            if !loose_baseline_seen.contains(&bucket) {
                                loose_baseline_seen.push(bucket);
                                loose_justified_lines += 1;
                            }
                        }
                    }
                } else if baseline_y + advance_pt > content_bottom + 2.5 {
                    page_bottom_overflow_count += 1;
                    page_bottom_overflow_max_pt =
                        page_bottom_overflow_max_pt.max(baseline_y + advance_pt - content_bottom);
                }
            }
            for g in glyphs.iter().filter(|g| g.glyph_id == 0) {
                if let Some(ch) = text
                    .get(g.cluster as usize..)
                    .and_then(|s| s.chars().next())
                    && !ch.is_whitespace()
                    && !ch.is_control()
                    && !crate::ja::is_variation_selector(ch)
                {
                    missing.insert(ch);
                }
            }
            for (base, selector) in text.chars().zip(text.chars().skip(1)) {
                if ('\u{E0100}'..='\u{E01EF}').contains(&selector)
                    && !fonts.face_covers_ivs(font_id.0, base, selector)
                {
                    variants.insert((base, selector));
                }
            }
        }
        let mut push = |code, severity, message| {
            tree.diagnostics.push(LayoutDiagnostic {
                page: page.page_number,
                code,
                severity,
                message,
            })
        };
        if !missing.is_empty() {
            let codes = missing
                .iter()
                .take(16)
                .map(|&c| format!("U+{:04X}", c as u32))
                .collect::<Vec<_>>()
                .join(", ");
            push(
                "missing-glyph",
                "error",
                format!("Missing glyphs ({}): {codes}", missing.len()),
            );
        }
        if !variants.is_empty() {
            let codes = variants
                .iter()
                .take(16)
                .map(|&(c, v)| format!("U+{:04X} U+{:X}", c as u32, v as u32))
                .collect::<Vec<_>>()
                .join(", ");
            push(
                "unsupported-ivs",
                "warning",
                format!("Selected font lacks IVS mapping: {codes}"),
            );
        }
        if last_heading && page.page_number < tree.pages.len() {
            push(
                "heading-at-page-end",
                "warning",
                "Last text on page is a heading.".into(),
            );
        }
        if horiz_overflow_count > 0 {
            push(
                "horizontal-line-overflow",
                "warning",
                format!(
                    "{horiz_overflow_count} horizontal text run(s) overflow the right content margin by up to {horiz_overflow_max_pt:.1}pt."
                ),
            );
        }
        if page_bottom_overflow_count > 0 {
            push(
                "page-content-overflow",
                "warning",
                format!(
                    "{page_bottom_overflow_count} body item(s) extend past the bottom content margin by up to {page_bottom_overflow_max_pt:.1}pt."
                ),
            );
        }
        if loose_justified_lines > 0 {
            push(
                "loose-justified-line",
                "warning",
                format!(
                    "{loose_justified_lines} justified line(s) contain excessively stretched inter-word spaces (>1.15em)."
                ),
            );
        }
    }
    tree.diagnostics.sort_by_key(|d| d.page);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{font::FontRole, prepare_document};

    #[test]
    fn vertical_diagnostics_and_overlays_use_the_run_advance_axis() {
        let mut fonts = FontBundle::new();
        let bytes = std::fs::read("/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf").unwrap();
        fonts.add_font(FontRole::Regular, bytes, 0).unwrap();
        let doc = prepare_document(
            "<html lang='ja'><style>@page {size:A5;margin:15mm} html {writing-mode:vertical-rl}</style><p>縦組みの行が右端を越えたと判定されない。</p></html>",
            &[],
        );
        let mut tree = paginate_document(&doc, &fonts).unwrap();
        assert!(!tree.diagnostics.iter().any(|d| d.code.contains("overflow")));
        assert!(find_page_overflow_rects(&tree.pages[0]).is_empty());
        // Check both the upright run and a horizontal run on the same page.
        for (vertical, code) in [
            (true, "page-content-overflow"),
            (false, "horizontal-line-overflow"),
        ] {
            let page = &mut tree.pages[0];
            let run = page
                .items
                .iter_mut()
                .find(|i| matches!(i.item, DrawItem::TextRun { .. }))
                .unwrap();
            if let DrawItem::TextRun {
                x,
                baseline_y,
                advance_pt,
                glyphs,
                rotation_deg,
                ..
            } = &mut run.item
            {
                assert_eq!(*rotation_deg, 0.0);
                *x = page.size.width_pt - page.margin_pt.right - 10.0;
                *baseline_y = page.size.height_pt - page.margin_pt.bottom - 10.0;
                *advance_pt = 30.0;
                if !vertical {
                    for g in glyphs.iter_mut() {
                        g.x_advance_pt = -g.y_advance_pt;
                        g.y_advance_pt = 0.0;
                    }
                }
                assert_eq!(vertical_advance(*rotation_deg, glyphs), vertical);
            }
            let rects = find_page_overflow_rects(page);
            assert_eq!(rects.len(), 1);
            assert_eq!(rects[0].h > rects[0].w, vertical);
            tree.diagnostics.clear();
            inspect(&mut tree, &fonts);
            let codes: Vec<_> = tree
                .diagnostics
                .iter()
                .filter(|d| d.code.contains("overflow"))
                .map(|d| d.code)
                .collect();
            assert_eq!(codes, [code]);
        }
    }
}
