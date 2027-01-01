// SPDX-License-Identifier: MIT OR Apache-2.0

//! Fixed-point Box / Glue / Penalty primitives for deterministic Knuth-Plass line breaking.

/// Scale factor converting typographic points (`pt`) into fixed-point scaled points (`sp = 1/64 pt`).
pub const SP_PER_PT: f64 = 64.0;

/// Penalty value prohibiting a line break (`+∞` in TeX).
pub const INF_PENALTY: i32 = 10_000;

/// Penalty value forcing a line break (`-∞` in TeX).
pub const FORCED_BREAK_PENALTY: i32 = -INF_PENALTY;

/// Convert a point measurement to deterministic fixed-point scaled points (`1/64 pt`).
#[inline]
pub fn pt_to_sp(pt: f32) -> i64 {
    if !pt.is_finite() {
        return 0;
    }
    let clamped = f64::from(pt).clamp(-1.0e12, 1.0e12);
    (clamped * SP_PER_PT).round() as i64
}

/// Convert fixed-point scaled points (`1/64 pt`) back to typographic points (`pt`).
#[inline]
pub fn sp_to_pt(sp: i64) -> f32 {
    (sp as f64 / SP_PER_PT) as f32
}

/// JLREQ §3.8 adjustment priority tier for elastic [`BreakItem::Glue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GlueTier {
    /// Tier 1: Consecutive or line-end CJK punctuation spaces (highest priority).
    Punctuation = 1,
    /// Tier 2: CJK-Latin / CJK-numeric quarter-em autospace.
    Autospace = 2,
    /// Tier 3: Latin word spaces and punctuation-adjacent gaps.
    WordSpace = 3,
    /// Tier 4: Solid CJK inter-character gaps (stretch-only fallback per JLREQ).
    Ideograph = 4,
    /// Infinite finishing glue at paragraph end.
    Finishing = 5,
}

/// One element in a Knuth-Plass paragraph stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakItem {
    /// Non-breakable, non-discardable content unit (word, CJK cluster, ruby, math, TCY).
    Box {
        /// Width (horizontal) or height (vertical) in scaled points (`1/64 pt`).
        width_sp: i64,
    },
    /// Elastic inter-unit space discarded when a break occurs here.
    Glue {
        /// Natural width in scaled points (`1/64 pt`).
        width_sp: i64,
        /// Maximum comfortable stretch in scaled points.
        stretch_sp: i64,
        /// Maximum comfortable shrink in scaled points.
        shrink_sp: i64,
        /// JLREQ adjustment priority tier.
        tier: GlueTier,
    },
    /// Explicit break opportunity or prohibition.
    Penalty {
        /// Additional width added only when breaking at this penalty (e.g. soft hyphen width).
        width_sp: i64,
        /// Break cost (`>= INF_PENALTY` forbids break; `<= FORCED_BREAK_PENALTY` forces break).
        penalty: i32,
        /// Flagged break (e.g. hyphenated break) penalized when occurring on consecutive lines.
        flagged: bool,
    },
}

impl BreakItem {
    /// Construct a [`BreakItem::Box`] from typographic points.
    #[inline]
    pub fn r#box(width_pt: f32) -> Self {
        Self::Box {
            width_sp: pt_to_sp(width_pt.max(0.0)),
        }
    }

    /// Construct a [`BreakItem::Glue`] from typographic points.
    #[inline]
    pub fn glue(width_pt: f32, stretch_pt: f32, shrink_pt: f32, tier: GlueTier) -> Self {
        Self::Glue {
            width_sp: pt_to_sp(width_pt.max(0.0)),
            stretch_sp: pt_to_sp(stretch_pt.max(0.0)),
            shrink_sp: pt_to_sp(shrink_pt.max(0.0)),
            tier,
        }
    }

    /// Construct a [`BreakItem::Penalty`] from typographic points.
    #[inline]
    pub fn penalty(width_pt: f32, penalty: i32, flagged: bool) -> Self {
        Self::Penalty {
            width_sp: pt_to_sp(width_pt.max(0.0)),
            penalty: penalty.clamp(FORCED_BREAK_PENALTY, INF_PENALTY),
            flagged,
        }
    }

    /// Construct a standard TeX finishing glue + forced break sequence at paragraph end.
    #[inline]
    pub fn paragraph_end_items() -> [Self; 2] {
        [
            Self::Glue {
                width_sp: 0,
                stretch_sp: 1_000_000 * 64,
                shrink_sp: 0,
                tier: GlueTier::Finishing,
            },
            Self::Penalty {
                width_sp: 0,
                penalty: FORCED_BREAK_PENALTY,
                flagged: false,
            },
        ]
    }
}

/// Parameters controlling the Knuth-Plass cost function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BreakParams {
    /// Base penalty added to every line (`l` in TeX; default `10`).
    pub line_penalty: i64,
    /// Extra demerits when two consecutive lines end at flagged breaks (e.g. hyphens).
    pub flagged_demerit: i128,
    /// Extra demerits when adjacent lines differ by more than 1 fitness class.
    pub fitness_demerit: i128,
    /// Extra demerits discouraging a tiny trailing orphan line (`< short_last_line_ratio`).
    pub short_last_line_demerit: i128,
    /// Fraction of target width below which a non-first final line incurs `short_last_line_demerit`.
    pub short_last_line_ratio: f64,
    /// Emergency stretch fraction of line width added in the final fallback pass.
    pub emergency_stretch_ratio: f64,
    /// Extra per-line stretch fraction used for ragged-margin text (`0.0` for justified text).
    pub ragged_stretch_ratio: f64,
}

impl Default for BreakParams {
    fn default() -> Self {
        Self {
            line_penalty: 10,
            flagged_demerit: 3_000,
            fitness_demerit: 3_000,
            short_last_line_demerit: 150_000,
            short_last_line_ratio: 0.22,
            emergency_stretch_ratio: 0.25,
            ragged_stretch_ratio: 0.0,
        }
    }
}

impl BreakParams {
    /// Preset tuned for ragged-margin (`left` / `center` / `right`) optimal breaking.
    pub fn ragged() -> Self {
        Self {
            ragged_stretch_ratio: 0.35,
            ..Self::default()
        }
    }
}

/// One chosen line slice returned by the line-breaking solver.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SolvedLine {
    /// Inclusive start item index in the input [`BreakItem`] slice.
    pub start: usize,
    /// Exclusive end item index in the input [`BreakItem`] slice (the break item itself is at `end`).
    pub end: usize,
    /// Whether this line ended on a flagged penalty (e.g. soft hyphen `&shy;`).
    pub ended_on_flagged_penalty: bool,
    /// Effective adjustment ratio `r` for this line (`< 0` shrink, `> 0` stretch, `0` exact).
    pub adjustment_ratio: f32,
    /// Computed line badness (`0..=10_000`).
    pub badness: u32,
}
