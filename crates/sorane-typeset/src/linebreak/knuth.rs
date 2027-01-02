// SPDX-License-Identifier: MIT OR Apache-2.0

//! Deterministic Knuth-Plass optimal paragraph line-breaking solver.

use super::model::{
    BreakItem, BreakParams, FORCED_BREAK_PENALTY, GlueTier, INF_PENALTY, SolvedLine,
};

#[derive(Clone, Copy)]
struct PrefixSums {
    width: i64,
    stretch: i64,
    shrink: i64,
}

#[derive(Clone, Copy)]
struct ActiveNode {
    /// Breakpoint index in `items` (`usize::MAX` for the virtual start-of-paragraph node).
    break_idx: usize,
    /// First non-discardable content item index for the line starting after `break_idx`.
    next_start: usize,
    /// Number of lines completed up to `break_idx`.
    line_num: usize,
    /// Fitness class (`0..=3`) of the line ending at `break_idx`.
    fitness: u8,
    /// Cumulative demerits up to `break_idx`.
    demerits: i128,
    /// Index of the previous `ActiveNode` in the node arena (`None` for start).
    prev: Option<usize>,
    /// Whether the line ending at `break_idx` broke on a flagged penalty.
    flagged: bool,
    /// Recorded adjustment ratio of the line ending at `break_idx`.
    ratio: f32,
    /// Recorded badness of the line ending at `break_idx`.
    badness: u32,
}

fn is_legal_break(items: &[BreakItem], idx: usize) -> bool {
    match items[idx] {
        BreakItem::Penalty { penalty, .. } => penalty < INF_PENALTY,
        BreakItem::Glue { .. } => idx > 0 && matches!(items[idx - 1], BreakItem::Box { .. }),
        BreakItem::Box { .. } => false,
    }
}

fn next_content_start(items: &[BreakItem], break_idx: usize) -> usize {
    let mut i = break_idx + 1;
    while i < items.len() {
        match items[i] {
            BreakItem::Box { .. } => break,
            BreakItem::Penalty { penalty, .. } if penalty <= FORCED_BREAK_PENALTY => break,
            BreakItem::Glue { .. } | BreakItem::Penalty { .. } => i += 1,
        }
    }
    i
}

fn fitness_class(r: f64) -> u8 {
    if r < -0.5 {
        0
    } else if r <= 0.5 {
        1
    } else if r <= 1.0 {
        2
    } else {
        3
    }
}

/// Maximum Knuth-Plass stream items before falling back cleanly to linear greedy wrapping.
pub(crate) const MAX_KP_ITEMS: usize = 8192;

/// Maximum concurrent active breakpoint nodes retained per step to prevent zero-width O(N^2) blowup.
const MAX_ACTIVE_NODES: usize = 128;

/// Run Knuth-Plass optimal line breaking across `items` (which must end with paragraph-end
/// finishing glue + forced break penalty, e.g. [`BreakItem::paragraph_end_items`]).
///
/// `line_width_sp(line_index)` returns the target inline measure in scaled points (`1/64 pt`)
/// for 0-based `line_index`.
///
/// Returns `None` only when an unbreakable box exceeds the available measure even with
/// emergency stretch, allowing callers to fall back safely to greedy + grapheme wrapping.
pub fn solve_knuth_plass<F>(
    items: &[BreakItem],
    line_width_sp: F,
    params: &BreakParams,
) -> Option<Vec<SolvedLine>>
where
    F: Fn(usize) -> i64,
{
    if items.is_empty() {
        return Some(Vec::new());
    }
    if items.len() > MAX_KP_ITEMS {
        return None;
    }

    // Precompute O(1) prefix sums of natural width, stretch, and shrink.
    let mut prefix = Vec::with_capacity(items.len() + 1);
    prefix.push(PrefixSums {
        width: 0,
        stretch: 0,
        shrink: 0,
    });
    for &item in items {
        let prev = prefix.last().copied().unwrap_or(PrefixSums {
            width: 0,
            stretch: 0,
            shrink: 0,
        });
        let next = match item {
            BreakItem::Box { width_sp } => PrefixSums {
                width: prev.width.saturating_add(width_sp),
                stretch: prev.stretch,
                shrink: prev.shrink,
            },
            BreakItem::Glue {
                width_sp,
                stretch_sp,
                shrink_sp,
                ..
            } => PrefixSums {
                width: prev.width.saturating_add(width_sp),
                stretch: prev.stretch.saturating_add(stretch_sp),
                shrink: prev.shrink.saturating_add(shrink_sp),
            },
            BreakItem::Penalty { .. } => prev,
        };
        prefix.push(next);
    }

    // Progressive tolerance passes (TeX pretolerance -> tolerance -> emergency stretch).
    let passes = [
        (1.5_f64, 0.0_f64),
        (3.5_f64, 0.0_f64),
        (8.0_f64, params.emergency_stretch_ratio),
        (24.0_f64, params.emergency_stretch_ratio * 2.5),
    ];

    for (tolerance, emergency_ratio) in passes {
        if let Some(lines) = solve_pass(
            items,
            &prefix,
            &line_width_sp,
            params,
            tolerance,
            emergency_ratio,
        ) {
            return Some(lines);
        }
    }
    None
}

fn solve_pass<F>(
    items: &[BreakItem],
    prefix: &[PrefixSums],
    line_width_sp: &F,
    params: &BreakParams,
    tolerance: f64,
    emergency_ratio: f64,
) -> Option<Vec<SolvedLine>>
where
    F: Fn(usize) -> i64,
{
    let n = items.len();
    let final_idx = n - 1;

    // Identify whether the penultimate item is finishing glue so we can measure natural
    // last-line width cleanly (for orphan/widow-word penalty).
    let has_finishing_glue = n >= 2
        && matches!(
            items[n - 2],
            BreakItem::Glue {
                tier: GlueTier::Finishing,
                ..
            }
        );

    let mut arena: Vec<ActiveNode> = Vec::with_capacity(64);
    arena.push(ActiveNode {
        break_idx: usize::MAX,
        next_start: 0,
        line_num: 0,
        fitness: 1,
        demerits: 0,
        prev: None,
        flagged: false,
        ratio: 0.0,
        badness: 0,
    });
    let mut active: Vec<usize> = vec![0];

    for b in 0..n {
        if !is_legal_break(items, b) {
            continue;
        }
        let (pen_w, penalty, flagged, is_forced) = match items[b] {
            BreakItem::Penalty {
                width_sp,
                penalty,
                flagged,
            } => (width_sp, penalty, flagged, penalty <= FORCED_BREAK_PENALTY),
            BreakItem::Glue { .. } => (0, 0, false, false),
            BreakItem::Box { .. } => unreachable!(),
        };

        // Best candidate reaching breakpoint `b` for each fitness class `0..=3`.
        let mut best_by_class: [Option<ActiveNode>; 4] = [None; 4];
        let mut next_active = Vec::with_capacity(active.len());

        for &node_idx in &active {
            let a = arena[node_idx];
            let start = a.next_start;
            if start > b {
                if !is_forced {
                    next_active.push(node_idx);
                }
                continue;
            }
            let target = line_width_sp(a.line_num).max(1);

            let line_w = prefix[b]
                .width
                .saturating_sub(prefix[start].width)
                .saturating_add(pen_w);
            let extra_ratio = params.ragged_stretch_ratio + emergency_ratio;
            let extra_sp = if extra_ratio > 0.0 {
                (target as f64 * extra_ratio).round() as i64
            } else {
                0
            };
            let line_y = prefix[b]
                .stretch
                .saturating_sub(prefix[start].stretch)
                .saturating_add(extra_sp);
            let line_z = prefix[b].shrink.saturating_sub(prefix[start].shrink);

            let r = if line_w < target {
                if line_y > 0 {
                    (target - line_w) as f64 / line_y as f64
                } else {
                    f64::INFINITY
                }
            } else if line_w > target {
                if line_z > 0 {
                    (target - line_w) as f64 / line_z as f64
                } else {
                    f64::NEG_INFINITY
                }
            } else {
                0.0
            };

            // Prune active node once this line is already too tight or we hit a forced break.
            let deactivate = r < -1.0 || is_forced;
            if !deactivate {
                next_active.push(node_idx);
            }

            // Feasibility check: allow exact/underfull forced breaks at paragraph end if finishing
            // glue absorbed the slack, otherwise require `-1.0 <= r <= tolerance`.
            if r < -1.0 || r > tolerance {
                continue;
            }

            let badness_f = (100.0 * r.abs().powi(3) + 0.5).floor().min(10_000.0);
            let badness = badness_f as i64;
            let mut d: i128 = if penalty >= 0 {
                let base = i128::from(params.line_penalty + badness + i64::from(penalty));
                base * base
            } else if penalty > FORCED_BREAK_PENALTY {
                let base = i128::from(params.line_penalty + badness);
                let p = i128::from(penalty);
                (base * base - p * p).max(0)
            } else {
                let base = i128::from(params.line_penalty + badness);
                base * base
            };

            if flagged && a.flagged {
                d += params.flagged_demerit;
            }
            let fclass = fitness_class(r);
            if a.break_idx != usize::MAX && a.fitness.abs_diff(fclass) > 1 {
                d += params.fitness_demerit;
            }

            // Discourage tiny orphan/widow trailing line on multi-line paragraphs.
            if b == final_idx && a.line_num >= 1 && params.short_last_line_demerit > 0 {
                let content_end = if has_finishing_glue {
                    b.saturating_sub(1)
                } else {
                    b
                };
                let natural_w = if content_end >= start {
                    prefix[content_end]
                        .width
                        .saturating_sub(prefix[start].width)
                        .max(0)
                } else {
                    0
                };
                let min_nice_w = (target as f64 * params.short_last_line_ratio).round() as i64;
                if natural_w > 0 && natural_w < min_nice_w {
                    d += params.short_last_line_demerit;
                }
            }

            let total_d = a.demerits.saturating_add(d);
            let cand = ActiveNode {
                break_idx: b,
                next_start: next_content_start(items, b),
                line_num: a.line_num + 1,
                fitness: fclass,
                demerits: total_d,
                prev: Some(node_idx),
                flagged,
                ratio: r.clamp(-1.0, tolerance) as f32,
                badness: badness as u32,
            };

            let slot = &mut best_by_class[usize::from(fclass)];
            let replace = match *slot {
                None => true,
                Some(prev_best) => {
                    cand.demerits < prev_best.demerits
                        || (cand.demerits == prev_best.demerits
                            && (cand.line_num < prev_best.line_num
                                || (cand.line_num == prev_best.line_num
                                    && cand.prev < prev_best.prev)))
                }
            };
            if replace {
                *slot = Some(cand);
            }
        }

        // Insert new surviving best nodes (at most 4 per breakpoint, deterministic class order).
        for cand in best_by_class.into_iter().flatten() {
            let idx = arena.len();
            arena.push(cand);
            next_active.push(idx);
        }
        if next_active.len() > MAX_ACTIVE_NODES {
            next_active.select_nth_unstable_by(MAX_ACTIVE_NODES, |&lhs, &rhs| {
                (arena[lhs].demerits, arena[lhs].line_num, lhs).cmp(&(
                    arena[rhs].demerits,
                    arena[rhs].line_num,
                    rhs,
                ))
            });
            next_active.truncate(MAX_ACTIVE_NODES);
            next_active.sort_unstable();
        }

        active = next_active;
        if active.is_empty() {
            return None;
        }
    }

    // Choose minimum-demerit terminal node at `final_idx`.
    let best_end = active
        .iter()
        .copied()
        .filter(|&i| arena[i].break_idx == final_idx)
        .min_by(|&a_i, &b_i| {
            let a = &arena[a_i];
            let b = &arena[b_i];
            a.demerits
                .cmp(&b.demerits)
                .then_with(|| a.line_num.cmp(&b.line_num))
                .then_with(|| a.prev.cmp(&b.prev))
        })?;

    let mut reversed = Vec::new();
    let mut cur = Some(best_end);
    while let Some(idx) = cur {
        let node = arena[idx];
        let Some(prev_idx) = node.prev else {
            break;
        };
        let start = arena[prev_idx].next_start;
        let mut end = node.break_idx;
        if end == final_idx && has_finishing_glue && end > start {
            end -= 1;
        }
        reversed.push(SolvedLine {
            start,
            end,
            ended_on_flagged_penalty: node.flagged,
            adjustment_ratio: node.ratio,
            badness: node.badness,
        });
        cur = node.prev;
    }
    reversed.reverse();
    Some(reversed)
}
