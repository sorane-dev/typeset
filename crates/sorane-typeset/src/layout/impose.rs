// SPDX-License-Identifier: MIT OR Apache-2.0

//! Commercial sheetfed press imposition (`spread` and saddle-stitch `booklet` signatures)
//! operating purely on paginated [`FragmentTree`] values.
//!
//! Supports:
//! - Left-bound (`BindingSide::Left`, 左綴じ / LTR) and Right-bound (`BindingSide::Right`, 右綴じ / Japanese vertical RTL) page ordering.
//! - 2-up reader's spreads (`ImpositionMode::Spread`) with optional standalone cover (`first_page_alone`).
//! - 2-up saddle-stitch printer's booklets (`ImpositionMode::Booklet`) with automatic padding to a multiple of 4 pages.
//! - Linear outer-to-inner creep / shingling compensation (`creep_pt`, ノド補正) for folded paper thickness.
//! - Optional wrap-around spine / gutter width (`spine_width_pt`, 背幅) with dual hinge fold marks.
//! - Automatic spine bleed clipping (`DrawItem::ClipPush` / `ClipPop`) so inner bleeds never cross the fold while preserving outer 3-edge bleed.

use serde::{Deserialize, Serialize};

use crate::{
    css::values::PageSize,
    layout::{
        DrawItem, FragmentTree, PageFragment, RectPt, SemanticTag, TaggedDrawItem,
        types::shift_draw_items_xy,
    },
    style::{MarkStyle, PageMarks, PhysicalEdges},
};

/// Conversion factor from millimeters to PDF points (`72 / 25.4`).
const MM_TO_PT: f32 = 72.0 / 25.4;

/// Physical binding edge of a printed publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BindingSide {
    /// Spine on the left edge (左綴じ — Western & Japanese horizontal publications, LTR progression).
    #[default]
    Left,
    /// Spine on the right edge (右綴じ — Japanese vertical publications, manga, RTL progression).
    Right,
}

/// Sheetfed imposition mode applied to paginated pages prior to PDF serialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImpositionMode {
    /// No imposition; emit single pages as laid out.
    #[default]
    None,
    /// 2-up reader's spreads (`[verso | recto]` for Left binding, `[recto | verso]` for Right binding).
    Spread,
    /// 2-up saddle-stitch booklet signatures (中綴じ小冊子面付け, padded to a multiple of 4 pages).
    Booklet,
}

/// Commercial sheetfed imposition configuration.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ImpositionOptions {
    /// Imposition layout mode (`None`, `Spread`, or `Booklet`).
    #[serde(default)]
    pub mode: ImpositionMode,
    /// Physical binding side (`Left` for LTR/horizontal, `Right` for Japanese vertical/RTL).
    #[serde(default)]
    pub binding: BindingSide,
    /// In [`ImpositionMode::Spread`], keep page 1 (and any unpaired final cover page) as a standalone
    /// single-page sheet. Set `false` to pair pages sequentially `(1,2), (3,4), ...` (e.g. wrap-around covers).
    /// Defaults to `true`.
    #[serde(default = "default_true")]
    pub first_page_alone: bool,
    /// Total outer-to-inner shingling / creep compensation (`pt`, ノド補正) for [`ImpositionMode::Booklet`].
    /// Positive values shift inner signature pages inward toward the spine linearly from `0` (outermost sheet)
    /// to `creep_pt` (innermost sheet) so outer fore-edge margins remain aligned after face-trimming.
    #[serde(default)]
    pub creep_pt: f32,
    /// Optional spine / center gutter width (`pt`, 背幅) inserted between the left and right page halves.
    /// Useful for wrap-around paperback/hardcover spreads (`[back | spine | front]`); when positive, two
    /// registration-color fold marks are placed at `slot_w` and `slot_w + spine_width_pt`.
    #[serde(default)]
    pub spine_width_pt: f32,
    /// Optional pages-per-signature (折り丁ページ数, e.g. `8`, `16`, `32`) for multi-signature
    /// [`ImpositionMode::Booklet`] imposition (糸かがり／並製折り丁). Rounded up to a multiple of 4
    /// (`>= 4`). When `None`, the entire document is imposed as a single saddle-stitch signature.
    #[serde(default)]
    pub signature_pages: Option<usize>,
    /// Emit bindery collation marks (背丁 / 丁合マーク) stepped vertically along the spine fold on the
    /// outermost front sheet of each booklet signature (K100% black `Artifact` bars).
    #[serde(default)]
    pub collation_marks: bool,
}

fn default_true() -> bool {
    true
}

impl Default for ImpositionOptions {
    fn default() -> Self {
        Self {
            mode: ImpositionMode::None,
            binding: BindingSide::Left,
            first_page_alone: true,
            creep_pt: 0.0,
            spine_width_pt: 0.0,
            signature_pages: None,
            collation_marks: false,
        }
    }
}

impl ImpositionOptions {
    /// Construct imposition options for the given [`ImpositionMode`].
    pub fn new(mode: ImpositionMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }

    /// Set the physical binding edge ([`BindingSide::Left`] or [`BindingSide::Right`]).
    pub fn with_binding(mut self, binding: BindingSide) -> Self {
        self.binding = binding;
        self
    }

    /// Control whether page 1 stands alone in [`ImpositionMode::Spread`] mode.
    pub fn with_first_page_alone(mut self, alone: bool) -> Self {
        self.first_page_alone = alone;
        self
    }

    /// Set total outer-to-inner booklet creep compensation in PDF points (`pt`).
    pub fn with_creep_pt(mut self, creep_pt: f32) -> Self {
        if creep_pt.is_finite() && creep_pt >= 0.0 {
            self.creep_pt = creep_pt;
        }
        self
    }

    /// Set total outer-to-inner booklet creep compensation in millimeters (`mm`).
    pub fn with_creep_mm(mut self, creep_mm: f32) -> Self {
        if creep_mm.is_finite() && creep_mm >= 0.0 {
            self.creep_pt = creep_mm * MM_TO_PT;
        }
        self
    }

    /// Set optional spine / gutter width in PDF points (`pt`).
    pub fn with_spine_width_pt(mut self, spine_width_pt: f32) -> Self {
        if spine_width_pt.is_finite() && spine_width_pt >= 0.0 {
            self.spine_width_pt = spine_width_pt;
        }
        self
    }

    /// Set optional spine / gutter width in millimeters (`mm`).
    pub fn with_spine_width_mm(mut self, spine_width_mm: f32) -> Self {
        if spine_width_mm.is_finite() && spine_width_mm >= 0.0 {
            self.spine_width_pt = spine_width_mm * MM_TO_PT;
        }
        self
    }

    /// Set pages per signature (折り丁, rounded up to a multiple of 4) for multi-signature booklet imposition.
    pub fn with_signature_pages(mut self, pages: usize) -> Self {
        self.signature_pages = (pages > 0).then(|| pages.div_ceil(4) * 4);
        self
    }

    /// Enable or disable bindery spine collation marks (背丁) on outermost signature fronts.
    pub fn with_collation_marks(mut self, enabled: bool) -> Self {
        self.collation_marks = enabled;
        self
    }
}

/// Planned imposed sheet specification before materializing [`PageFragment`] items.
enum SheetPlan {
    /// Standalone single-page sheet (used for cover/back-cover when `Spread` has `first_page_alone`).
    Single(usize),
    /// 2-up imposed sheet placing `left` and `right` source pages side-by-side with optional inward `creep_pt`
    /// and optional bindery collation mark index (背丁).
    Pair {
        left: Option<usize>,
        right: Option<usize>,
        creep_pt: f32,
        collation_sig_idx: Option<usize>,
    },
}

fn sanitize_non_negative(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

fn build_spread_plan(page_count: usize, opts: &ImpositionOptions) -> Vec<SheetPlan> {
    let mut plans = Vec::new();
    let mut cursor = 0usize;
    if opts.first_page_alone && page_count > 0 {
        plans.push(SheetPlan::Single(0));
        cursor = 1;
    }
    while cursor < page_count {
        let a = cursor;
        let b = cursor + 1;
        if b < page_count {
            let (left, right) = match opts.binding {
                BindingSide::Left => (Some(a), Some(b)),
                BindingSide::Right => (Some(b), Some(a)),
            };
            plans.push(SheetPlan::Pair {
                left,
                right,
                creep_pt: 0.0,
                collation_sig_idx: None,
            });
            cursor += 2;
        } else {
            if opts.first_page_alone {
                plans.push(SheetPlan::Single(a));
            } else {
                let (left, right) = match opts.binding {
                    BindingSide::Left => (Some(a), None),
                    BindingSide::Right => (None, Some(a)),
                };
                plans.push(SheetPlan::Pair {
                    left,
                    right,
                    creep_pt: 0.0,
                    collation_sig_idx: None,
                });
            }
            cursor += 1;
        }
    }
    plans
}

fn build_booklet_plan(page_count: usize, opts: &ImpositionOptions) -> Vec<SheetPlan> {
    if page_count == 0 {
        return Vec::new();
    }
    let total_creep = sanitize_non_negative(opts.creep_pt);
    let sig_size = opts
        .signature_pages
        .filter(|&n| n > 0)
        .map(|n| n.div_ceil(4) * 4)
        .unwrap_or_else(|| page_count.div_ceil(4) * 4);
    let sig_count = page_count.div_ceil(sig_size);
    let mut plans = Vec::with_capacity(sig_count * (sig_size / 2));

    for sig_idx in 0..sig_count {
        let base = sig_idx * sig_size;
        let sig_actual = (page_count - base).min(sig_size);
        let padded_n = sig_actual.div_ceil(4) * 4;
        let sheet_count = padded_n / 4;
        let page_opt = |local_idx: usize| (local_idx < sig_actual).then_some(base + local_idx);

        for s in 0..sheet_count {
            let shift = if sheet_count > 1 && total_creep > 0.0 {
                total_creep * (s as f32) / ((sheet_count - 1) as f32)
            } else {
                0.0
            };
            let front_outer = padded_n - 1 - 2 * s;
            let front_inner = 2 * s;
            let back_inner = 2 * s + 1;
            let back_outer = padded_n - 2 - 2 * s;

            let (front_left, front_right, back_left, back_right) = match opts.binding {
                // Left binding (左綴じ): front = [N-2s | 2s+1], back = [2s+2 | N-1-2s] (1-based)
                BindingSide::Left => (
                    page_opt(front_outer),
                    page_opt(front_inner),
                    page_opt(back_inner),
                    page_opt(back_outer),
                ),
                // Right binding (右綴じ): front = [2s+1 | N-2s], back = [N-1-2s | 2s+2] (1-based)
                BindingSide::Right => (
                    page_opt(front_inner),
                    page_opt(front_outer),
                    page_opt(back_outer),
                    page_opt(back_inner),
                ),
            };

            plans.push(SheetPlan::Pair {
                left: front_left,
                right: front_right,
                creep_pt: shift,
                collation_sig_idx: (opts.collation_marks && s == 0).then_some(sig_idx),
            });
            plans.push(SheetPlan::Pair {
                left: back_left,
                right: back_right,
                creep_pt: shift,
                collation_sig_idx: None,
            });
        }
    }
    plans
}

fn push_clipped_half(
    out_items: &mut Vec<TaggedDrawItem>,
    src_page: &PageFragment,
    dx: f32,
    dy: f32,
    clip_rect: RectPt,
) {
    if src_page.items.is_empty() {
        return;
    }
    out_items.push(TaggedDrawItem {
        tag: SemanticTag::Artifact,
        item: DrawItem::ClipPush {
            rect: clip_rect,
            radius_pt: 0.0,
        },
    });
    let mut shifted = src_page.items.clone();
    shift_draw_items_xy(&mut shifted, dx, dy);
    out_items.extend(shifted);
    out_items.push(TaggedDrawItem {
        tag: SemanticTag::Artifact,
        item: DrawItem::ClipPop,
    });
}

/// Transform a paginated [`FragmentTree`] into commercial 2-up press sheets (`Spread` or `Booklet`).
///
/// When `opts.mode == ImpositionMode::None` or `tree.pages.is_empty()`, returns an unmodified clone
/// of `tree`. All document outlines, anchor targets, and layout diagnostics are remapped to the
/// imposed sheet indices.
pub fn impose_fragment_tree(tree: &FragmentTree, opts: &ImpositionOptions) -> FragmentTree {
    if opts.mode == ImpositionMode::None || tree.pages.is_empty() {
        return tree.clone();
    }

    let plans = match opts.mode {
        ImpositionMode::None => return tree.clone(),
        ImpositionMode::Spread => build_spread_plan(tree.pages.len(), opts),
        ImpositionMode::Booklet => build_booklet_plan(tree.pages.len(), opts),
    };

    let fallback_page = &tree.pages[0];
    let spine_w = sanitize_non_negative(opts.spine_width_pt);
    let mut imposed_pages: Vec<PageFragment> = Vec::with_capacity(plans.len());
    let mut page_remap: Vec<usize> = vec![0; tree.pages.len()];

    for (sheet_idx, plan) in plans.into_iter().enumerate() {
        let sheet_num = sheet_idx + 1;
        match plan {
            SheetPlan::Single(src_idx) => {
                let mut page = tree.pages[src_idx].clone();
                page.page_number = sheet_num;
                page.display_page_number = sheet_num;
                page.page_counter_style = None;
                page.fold_marks_x_pt.clear();
                page_remap[src_idx] = sheet_idx;
                imposed_pages.push(page);
            }
            SheetPlan::Pair {
                left,
                right,
                creep_pt,
                collation_sig_idx,
            } => {
                let left_page = left.map(|i| &tree.pages[i]);
                let right_page = right.map(|i| &tree.pages[i]);

                let slot_w = left_page
                    .map(|p| p.size.width_pt)
                    .into_iter()
                    .chain(right_page.map(|p| p.size.width_pt))
                    .fold(0.0_f32, f32::max);
                let slot_w = if slot_w > 0.0 {
                    slot_w
                } else {
                    fallback_page.size.width_pt
                };
                let slot_h = left_page
                    .map(|p| p.size.height_pt)
                    .into_iter()
                    .chain(right_page.map(|p| p.size.height_pt))
                    .fold(0.0_f32, f32::max);
                let slot_h = if slot_h > 0.0 {
                    slot_h
                } else {
                    fallback_page.size.height_pt
                };

                let sheet_w = 2.0 * slot_w + spine_w;
                let sheet_h = slot_h;
                let bleed = left_page
                    .map(|p| p.bleed_pt.max(0.0))
                    .into_iter()
                    .chain(right_page.map(|p| p.bleed_pt.max(0.0)))
                    .fold(0.0_f32, f32::max);

                let marks = PageMarks {
                    crop: left_page.is_some_and(|p| p.marks.crop)
                        || right_page.is_some_and(|p| p.marks.crop),
                    cross: left_page.is_some_and(|p| p.marks.cross)
                        || right_page.is_some_and(|p| p.marks.cross),
                };
                let marks_style = if left_page.is_some_and(|p| p.marks_style == MarkStyle::Japanese)
                    || right_page.is_some_and(|p| p.marks_style == MarkStyle::Japanese)
                {
                    MarkStyle::Japanese
                } else {
                    MarkStyle::Western
                };

                let margin_pt = PhysicalEdges {
                    top: left_page
                        .or(right_page)
                        .map_or(fallback_page.margin_pt.top, |p| p.margin_pt.top),
                    right: right_page
                        .or(left_page)
                        .map_or(fallback_page.margin_pt.right, |p| p.margin_pt.right),
                    bottom: left_page
                        .or(right_page)
                        .map_or(fallback_page.margin_pt.bottom, |p| p.margin_pt.bottom),
                    left: left_page
                        .or(right_page)
                        .map_or(fallback_page.margin_pt.left, |p| p.margin_pt.left),
                };

                let fold_marks_x_pt = if spine_w > 0.01 {
                    vec![slot_w, slot_w + spine_w]
                } else {
                    vec![slot_w]
                };

                let mut items = Vec::with_capacity(
                    left_page.map_or(0, |p| p.items.len() + 2)
                        + right_page.map_or(0, |p| p.items.len() + 2)
                        + usize::from(collation_sig_idx.is_some()),
                );

                // Clamp creep so shifted pages never exceed half the slot width.
                let safe_creep = creep_pt.min(slot_w * 0.25);

                if let (Some(src_idx), Some(lp)) = (left, left_page) {
                    page_remap[src_idx] = sheet_idx;
                    // Align left page's spine edge to `slot_w` (+ inward creep shift).
                    let dx = (slot_w - lp.size.width_pt) + safe_creep;
                    let dy = (sheet_h - lp.size.height_pt) * 0.5;
                    let left_clip = RectPt {
                        x: -bleed,
                        y: -bleed,
                        w: slot_w + bleed,
                        h: sheet_h + 2.0 * bleed,
                    };
                    push_clipped_half(&mut items, lp, dx, dy, left_clip);
                }

                if let (Some(src_idx), Some(rp)) = (right, right_page) {
                    page_remap[src_idx] = sheet_idx;
                    // Align right page's spine edge to `slot_w + spine_w` (- inward creep shift).
                    let dx = (slot_w + spine_w) - safe_creep;
                    let dy = (sheet_h - rp.size.height_pt) * 0.5;
                    let right_clip = RectPt {
                        x: slot_w + spine_w,
                        y: -bleed,
                        w: slot_w + bleed,
                        h: sheet_h + 2.0 * bleed,
                    };
                    push_clipped_half(&mut items, rp, dx, dy, right_clip);
                }

                if let Some(sig_idx) = collation_sig_idx {
                    // Bindery collation mark (背丁): K100% step bar centered on the spine fold.
                    const MARK_W: f32 = 3.0;
                    const MARK_H: f32 = 8.0;
                    const MARK_STEP: f32 = 10.0;
                    let top_anchor = (margin_pt.top * 0.5).clamp(18.0, 48.0);
                    let usable_h = (sheet_h - top_anchor * 2.0).max(MARK_H);
                    let max_steps = ((usable_h / MARK_STEP).floor() as usize).max(1);
                    let mark_y = top_anchor + (sig_idx % max_steps) as f32 * MARK_STEP;
                    let spine_center_x = slot_w + spine_w * 0.5;
                    items.push(TaggedDrawItem {
                        tag: SemanticTag::Artifact,
                        item: DrawItem::Rect {
                            rect: RectPt {
                                x: spine_center_x - MARK_W * 0.5,
                                y: mark_y,
                                w: MARK_W,
                                h: MARK_H,
                            },
                            fill: Some(crate::inline::PaintColor::cmyk(0, 0, 0, 255)),
                            stroke: None,
                        },
                    });
                }

                let baseline_grid_pt = left_page
                    .and_then(|p| p.baseline_grid_pt)
                    .or_else(|| right_page.and_then(|p| p.baseline_grid_pt));
                imposed_pages.push(PageFragment {
                    page_number: sheet_num,
                    display_page_number: sheet_num,
                    page_counter_style: None,
                    page_name: None,
                    size: PageSize {
                        width_pt: sheet_w,
                        height_pt: sheet_h,
                    },
                    margin_pt,
                    bleed_pt: bleed,
                    marks,
                    marks_style,
                    fold_marks_x_pt,
                    baseline_grid_pt,
                    items,
                });
            }
        }
    }

    let outlines = tree
        .outlines
        .iter()
        .cloned()
        .map(|mut o| {
            if let Some(&mapped) = page_remap.get(o.page_index) {
                o.page_index = mapped;
            }
            o
        })
        .collect();

    let anchors = tree
        .anchors
        .iter()
        .map(|(k, &v)| {
            let mut mapped = v;
            if let Some(&dst) = page_remap.get(v.page_index) {
                mapped.page_index = dst;
                mapped.display_page_number = dst + 1;
            }
            (k.clone(), mapped)
        })
        .collect();

    let diagnostics = tree
        .diagnostics
        .iter()
        .cloned()
        .map(|mut d| {
            if d.page > 0
                && let Some(&dst) = page_remap.get(d.page - 1)
            {
                d.page = dst + 1;
            }
            d
        })
        .collect();

    FragmentTree {
        diagnostics,
        pages: imposed_pages,
        outlines,
        anchors,
        convergence: tree.convergence,
        index_entries: tree.index_entries.clone(),
        reading_progression: tree.reading_progression,
    }
}
