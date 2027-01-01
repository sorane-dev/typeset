// SPDX-License-Identifier: MIT OR Apache-2.0

//! Balanced line breaking (`text-wrap: balance`) via deterministic binary search over target measure.

use super::{
    knuth::solve_knuth_plass,
    model::{BreakItem, BreakParams, GlueTier, SolvedLine},
};

/// Maximum number of lines eligible for `text-wrap: balance` (per CSS Text 4 guidance to keep
/// balancing fast and bounded on long blocks).
pub const MAX_BALANCE_LINES: usize = 10;

/// Compute balanced line breaks that preserve the minimum line count achieved at `line_width_sp`
/// while minimizing the maximum line measure across lines.
///
/// Falls back to standard [`solve_knuth_plass`] when the paragraph has `<= 1` line or exceeds
/// [`MAX_BALANCE_LINES`].
pub fn solve_balanced<F>(
    items: &[BreakItem],
    line_width_sp: F,
    params: &BreakParams,
) -> Option<Vec<SolvedLine>>
where
    F: Fn(usize) -> i64,
{
    let mut base_params = *params;
    if base_params.ragged_stretch_ratio <= 0.0 {
        base_params.ragged_stretch_ratio = 0.25;
    }
    let baseline = solve_knuth_plass(items, &line_width_sp, &base_params)?;
    let target_lines = baseline.len();
    if target_lines <= 1 || target_lines > MAX_BALANCE_LINES {
        return Some(baseline);
    }

    // Measure total natural content width and widest unbreakable box.
    let mut total_w: i64 = 0;
    let mut max_box_w: i64 = 1;
    for &item in items {
        match item {
            BreakItem::Box { width_sp } => {
                total_w = total_w.saturating_add(width_sp);
                max_box_w = max_box_w.max(width_sp);
            }
            BreakItem::Glue { width_sp, tier, .. } if tier != GlueTier::Finishing => {
                total_w = total_w.saturating_add(width_sp);
            }
            _ => {}
        }
    }

    let max_measure = (0..target_lines)
        .map(&line_width_sp)
        .max()
        .unwrap_or(1)
        .max(1);
    let mut lo = (total_w / target_lines as i64)
        .max(max_box_w)
        .min(max_measure);
    let mut hi = max_measure;
    let mut best = baseline;

    let mut search_params = base_params;
    search_params.short_last_line_demerit = 0;

    // 12 deterministic integer bisection iterations (~0.024% precision).
    for _ in 0..12 {
        if lo >= hi {
            break;
        }
        let mid = lo + (hi - lo) / 2;
        let cand = solve_knuth_plass(
            items,
            |line_idx| line_width_sp(line_idx).min(mid).max(max_box_w),
            &search_params,
        );
        if let Some(lines) = cand
            && lines.len() <= target_lines
        {
            best = lines;
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }

    Some(best)
}
