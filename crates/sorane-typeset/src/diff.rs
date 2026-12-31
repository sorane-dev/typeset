// SPDX-License-Identifier: MIT OR Apache-2.0

//! Visual revision diff and redline proof generation between two paginated [`FragmentTree`]s.
//!
//! Compares laid-out pages line-by-line (supporting both horizontal and `vertical-rl` documents)
//! to classify additions, deletions, modifications, and geometry shifts (`Moved`), and builds a
//! proof [`FragmentTree`] annotated with translucent highlights and outer-margin change bars (`|`).

use serde::{Deserialize, Serialize};

use crate::{
    inline::{ColorRgba, PaintColor},
    layout::{DrawItem, FragmentTree, PageFragment, RectPt, SemanticTag, TaggedDrawItem},
    style::WritingMode,
};

/// Classification of a layout revision difference between two editions.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiffChangeKind {
    /// New line or media block added in the revised edition.
    Added,
    /// Line or media block removed relative to the baseline edition.
    Removed,
    /// Existing line replaced with revised text in place.
    Modified,
    /// Identical text/media block shifted by more than `2.0 pt` in position.
    Moved,
}

/// Single localized change detected between two paginated editions.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiffChange {
    /// 1-based physical page number.
    pub page: usize,
    /// Change category.
    pub kind: DiffChangeKind,
    /// Bounding box (`pt`) in trim-page coordinates where the change occurred.
    pub rect: RectPt,
    /// Text in the baseline edition (present for `Removed` and `Modified`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    /// Text in the revised edition (present for `Added`, `Modified`, and `Moved`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_text: Option<String>,
}

/// Per-page diff counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageDiffSummary {
    /// 1-based physical page number.
    pub page: usize,
    /// Number of added lines/blocks.
    pub added: usize,
    /// Number of removed lines/blocks.
    pub removed: usize,
    /// Number of modified lines/blocks.
    pub modified: usize,
    /// Number of repositioned lines/blocks.
    pub moved: usize,
    /// `true` when at least one change occurred on this page.
    pub changed: bool,
}

/// Complete structured revision diff report across two paginated [`FragmentTree`]s.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DocumentDiffReport {
    /// Total physical pages in the baseline (`old`) document.
    pub old_page_count: usize,
    /// Total physical pages in the revised (`new`) document.
    pub new_page_count: usize,
    /// 1-based page numbers containing at least one difference.
    pub changed_pages: Vec<usize>,
    /// Per-page change summary covering `1..=max(old_page_count, new_page_count)`.
    pub pages: Vec<PageDiffSummary>,
    /// Ordered list of individual change records.
    pub changes: Vec<DiffChange>,
    /// `true` when page counts match and zero changes were detected.
    pub identical: bool,
}

#[derive(Debug, Clone)]
struct PageLineAtom {
    key: String,
    display: String,
    rect: RectPt,
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn extract_page_atoms(page: &PageFragment, is_vertical: bool) -> Vec<PageLineAtom> {
    struct Bucket {
        axis_pt: f32,
        runs: Vec<(f32, String, RectPt)>,
    }

    let mut buckets: Vec<Bucket> = Vec::new();
    let mut media_atoms: Vec<PageLineAtom> = Vec::new();

    for tagged in &page.items {
        if matches!(tagged.tag, SemanticTag::Artifact) {
            continue;
        }
        match &tagged.item {
            DrawItem::TextRun {
                x,
                baseline_y,
                font_size_pt,
                advance_pt,
                text,
                rotation_deg,
                ..
            } => {
                if text.trim().is_empty() {
                    continue;
                }
                let fs = font_size_pt.max(6.0);
                let rect = if is_vertical || rotation_deg.abs() > 45.0 {
                    RectPt {
                        x: (*x - fs * 0.5).max(0.0),
                        y: *baseline_y,
                        w: fs,
                        h: advance_pt.max(fs),
                    }
                } else {
                    RectPt {
                        x: *x,
                        y: (*baseline_y - fs * 0.85).max(0.0),
                        w: advance_pt.max(fs * 0.5),
                        h: fs * 1.15,
                    }
                };
                let axis = if is_vertical { *x } else { *baseline_y };
                let sort_coord = if is_vertical { *baseline_y } else { *x };
                if let Some(b) = buckets.iter_mut().find(|b| (b.axis_pt - axis).abs() <= 2.5) {
                    b.runs.push((sort_coord, text.clone(), rect));
                } else {
                    buckets.push(Bucket {
                        axis_pt: axis,
                        runs: vec![(sort_coord, text.clone(), rect)],
                    });
                }
            }
            DrawItem::Svg { rect, svg_bytes } => {
                let h = fnv1a_64(svg_bytes);
                media_atoms.push(PageLineAtom {
                    key: format!("[svg:{h:016x}]"),
                    display: "[SVG Figure]".to_owned(),
                    rect: *rect,
                });
            }
            DrawItem::RasterImage { rect, data, .. } => {
                let h = fnv1a_64(data);
                media_atoms.push(PageLineAtom {
                    key: format!("[img:{h:016x}]"),
                    display: "[Image]".to_owned(),
                    rect: *rect,
                });
            }
            _ => {}
        }
    }

    // Sort buckets in reading order (vertical-rl: right-to-left X; horizontal: top-to-bottom Y).
    if is_vertical {
        buckets.sort_by(|a, b| b.axis_pt.total_cmp(&a.axis_pt));
    } else {
        buckets.sort_by(|a, b| a.axis_pt.total_cmp(&b.axis_pt));
    }

    let mut out = Vec::with_capacity(buckets.len() + media_atoms.len());
    for mut b in buckets {
        b.runs.sort_by(|a, c| a.0.total_cmp(&c.0));
        let mut text = String::new();
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for (_, t, r) in &b.runs {
            text.push_str(t);
            min_x = min_x.min(r.x);
            min_y = min_y.min(r.y);
            max_x = max_x.max(r.x + r.w);
            max_y = max_y.max(r.y + r.h);
        }
        let trimmed = text.trim().to_owned();
        if !trimmed.is_empty() && min_x.is_finite() {
            out.push(PageLineAtom {
                key: trimmed.clone(),
                display: trimmed,
                rect: RectPt {
                    x: min_x,
                    y: min_y,
                    w: (max_x - min_x).max(4.0),
                    h: (max_y - min_y).max(6.0),
                },
            });
        }
    }
    out.extend(media_atoms);
    out
}

/// Compute LCS index pairs `(old_idx, new_idx)` between two slices of line atoms.
fn lcs_match_pairs(old: &[PageLineAtom], new: &[PageLineAtom]) -> Vec<(usize, usize)> {
    let m = old.len();
    let n = new.len();
    if m == 0 || n == 0 {
        return Vec::new();
    }
    // Bound DP table size for pathological huge pages.
    if m.saturating_mul(n) > 400_000 {
        let mut pairs = Vec::new();
        let limit = m.min(n);
        for i in 0..limit {
            if old[i].key == new[i].key {
                pairs.push((i, i));
            }
        }
        return pairs;
    }

    let stride = n + 1;
    let mut dp = vec![0u32; (m + 1) * stride];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * stride + j] = if old[i].key == new[j].key {
                dp[(i + 1) * stride + (j + 1)] + 1
            } else {
                dp[(i + 1) * stride + j].max(dp[i * stride + (j + 1)])
            };
        }
    }

    let mut pairs = Vec::new();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < m && j < n {
        if old[i].key == new[j].key {
            pairs.push((i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * stride + j] >= dp[i * stride + (j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// Compare two paginated [`FragmentTree`]s page-by-page and produce a structured [`DocumentDiffReport`].
pub fn diff_fragment_trees(old: &FragmentTree, new: &FragmentTree) -> DocumentDiffReport {
    let old_page_count = old.pages.len();
    let new_page_count = new.pages.len();
    let max_pages = old_page_count.max(new_page_count);
    let is_vertical =
        new.reading_progression.is_vertical() || old.reading_progression.is_vertical();

    let mut pages = Vec::with_capacity(max_pages);
    let mut changes = Vec::new();
    let mut changed_pages = Vec::new();

    for idx in 0..max_pages {
        let page_num = idx + 1;
        let old_atoms = old
            .pages
            .get(idx)
            .map(|p| extract_page_atoms(p, is_vertical))
            .unwrap_or_default();
        let new_atoms = new
            .pages
            .get(idx)
            .map(|p| extract_page_atoms(p, is_vertical))
            .unwrap_or_default();

        let pairs = lcs_match_pairs(&old_atoms, &new_atoms);
        let mut added = 0usize;
        let mut removed = 0usize;
        let mut modified = 0usize;
        let mut moved = 0usize;

        let mut oi = 0usize;
        let mut ni = 0usize;
        // Process unmatched spans between LCS anchors, plus trailing unmatched items.
        let mut anchors = pairs.clone();
        anchors.push((old_atoms.len(), new_atoms.len()));

        for (next_o, next_n) in anchors {
            let gap_o = next_o - oi;
            let gap_n = next_n - ni;
            let paired = gap_o.min(gap_n);
            for k in 0..paired {
                modified += 1;
                changes.push(DiffChange {
                    page: page_num,
                    kind: DiffChangeKind::Modified,
                    rect: new_atoms[ni + k].rect,
                    old_text: Some(old_atoms[oi + k].display.clone()),
                    new_text: Some(new_atoms[ni + k].display.clone()),
                });
            }
            for k in paired..gap_o {
                removed += 1;
                changes.push(DiffChange {
                    page: page_num,
                    kind: DiffChangeKind::Removed,
                    rect: old_atoms[oi + k].rect,
                    old_text: Some(old_atoms[oi + k].display.clone()),
                    new_text: None,
                });
            }
            for k in paired..gap_n {
                added += 1;
                changes.push(DiffChange {
                    page: page_num,
                    kind: DiffChangeKind::Added,
                    rect: new_atoms[ni + k].rect,
                    old_text: None,
                    new_text: Some(new_atoms[ni + k].display.clone()),
                });
            }

            if next_o < old_atoms.len() && next_n < new_atoms.len() {
                let oa = &old_atoms[next_o];
                let na = &new_atoms[next_n];
                if (oa.rect.x - na.rect.x).abs() > 2.0 || (oa.rect.y - na.rect.y).abs() > 2.0 {
                    moved += 1;
                    changes.push(DiffChange {
                        page: page_num,
                        kind: DiffChangeKind::Moved,
                        rect: na.rect,
                        old_text: Some(oa.display.clone()),
                        new_text: Some(na.display.clone()),
                    });
                }
            }
            oi = next_o + 1;
            ni = next_n + 1;
        }

        let changed = added + removed + modified + moved > 0;
        if changed {
            changed_pages.push(page_num);
        }
        pages.push(PageDiffSummary {
            page: page_num,
            added,
            removed,
            modified,
            moved,
            changed,
        });
    }

    let identical = old_page_count == new_page_count && changes.is_empty();
    DocumentDiffReport {
        old_page_count,
        new_page_count,
        changed_pages,
        pages,
        changes,
        identical,
    }
}

/// Build an annotated revision redline proof [`FragmentTree`] from `old` -> `new`, overlaying
/// translucent highlights and outer-margin change bars (`|` / 変更傍線) as `SemanticTag::Artifact`.
pub fn build_revision_proof_tree(
    old: &FragmentTree,
    new: &FragmentTree,
) -> (FragmentTree, DocumentDiffReport) {
    let report = diff_fragment_trees(old, new);
    let mut proof = new.clone();
    let is_rtl_book = proof.reading_progression == WritingMode::VerticalRl;

    let add_fill = PaintColor::Rgba(ColorRgba {
        r: 26,
        g: 158,
        b: 78,
        a: 44,
    });
    let add_bar = PaintColor::Rgba(ColorRgba {
        r: 22,
        g: 138,
        b: 66,
        a: 235,
    });
    let mod_fill = PaintColor::Rgba(ColorRgba {
        r: 220,
        g: 38,
        b: 38,
        a: 48,
    });
    let mod_bar = PaintColor::Rgba(ColorRgba {
        r: 205,
        g: 24,
        b: 24,
        a: 240,
    });
    let mov_fill = PaintColor::Rgba(ColorRgba {
        r: 245,
        g: 158,
        b: 11,
        a: 46,
    });
    let mov_bar = PaintColor::Rgba(ColorRgba {
        r: 217,
        g: 119,
        b: 6,
        a: 235,
    });

    for change in &report.changes {
        let Some(page) = proof.pages.get_mut(change.page.saturating_sub(1)) else {
            continue;
        };
        let is_odd_page = change.page % 2 == 1;
        // Outer edge: right on LTR odd (recto) or RTL even; left on LTR even (verso) or RTL odd.
        let bar_on_right = if is_rtl_book {
            !is_odd_page
        } else {
            is_odd_page
        };
        let bar_x = if bar_on_right {
            (page.size.width_pt - page.margin_pt.right * 0.55).clamp(4.0, page.size.width_pt - 6.0)
        } else {
            (page.margin_pt.left * 0.45).clamp(4.0, page.size.width_pt - 6.0)
        };

        let (fill, bar_color, highlight_rect) = match change.kind {
            DiffChangeKind::Added => (add_fill.clone(), add_bar.clone(), change.rect),
            DiffChangeKind::Modified => (mod_fill.clone(), mod_bar.clone(), change.rect),
            DiffChangeKind::Moved => (mov_fill.clone(), mov_bar.clone(), change.rect),
            DiffChangeKind::Removed => (
                mod_bar.clone(),
                mod_bar.clone(),
                RectPt {
                    x: change.rect.x,
                    y: change.rect.y,
                    w: change.rect.w.max(24.0),
                    h: 1.4,
                },
            ),
        };

        page.items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: DrawItem::Rect {
                rect: highlight_rect,
                fill: Some(fill),
                stroke: None,
            },
        });
        page.items.push(TaggedDrawItem {
            tag: SemanticTag::Artifact,
            item: DrawItem::Rect {
                rect: RectPt {
                    x: bar_x,
                    y: change.rect.y,
                    w: 2.0,
                    h: change.rect.h.max(8.0),
                },
                fill: Some(bar_color),
                stroke: None,
            },
        });
    }

    (proof, report)
}
