// SPDX-License-Identifier: MIT OR Apache-2.0

//! Writing-mode-agnostic Knuth-Plass optimal and balanced paragraph line breaking.
//!
//! Uses fixed-point `1/64 pt` scaled points (`sp`) throughout dynamic programming so break
//! decisions are 100% byte-identical across native and `wasm32-unknown-unknown`.

mod balance;
pub mod hyphen;
mod knuth;
mod model;

pub use balance::{MAX_BALANCE_LINES, solve_balanced};
pub use hyphen::{LiangHyphenator, hyphenate_word, is_builtin_hyphenation_enabled};
pub(crate) use knuth::MAX_KP_ITEMS;
pub use knuth::solve_knuth_plass;
pub use model::{
    BreakItem, BreakParams, FORCED_BREAK_PENALTY, GlueTier, INF_PENALTY, SP_PER_PT, SolvedLine,
    pt_to_sp, sp_to_pt,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn latin_words_to_items(words: &[&str], char_w_pt: f32, space_w_pt: f32) -> Vec<BreakItem> {
        let mut items = Vec::new();
        for (i, w) in words.iter().enumerate() {
            if i > 0 {
                items.push(BreakItem::glue(
                    space_w_pt,
                    space_w_pt * 0.5,
                    space_w_pt * 0.33,
                    GlueTier::WordSpace,
                ));
            }
            items.push(BreakItem::r#box(w.chars().count() as f32 * char_w_pt));
        }
        items.extend_from_slice(&BreakItem::paragraph_end_items());
        items
    }

    #[test]
    fn knuth_plass_avoids_orphan_last_word_compared_to_greedy() {
        // 5 words: widths 50, 50, 50, 50, 15 with space=5pt in a 165pt column:
        // Greedy puts 3 words (50+5+50+5+50 = 160pt) on line 1, leaving "50 + 5 + 15" or
        // with 4 words (50, 50, 50, 15) in 165pt -> greedy: [50,50,50]=160, [15]=15 (orphan!).
        // Knuth-Plass with ragged params pulls one word down to avoid the tiny trailing orphan.
        let words = ["alpha", "bravo", "delta", "ok"];
        let items = latin_words_to_items(&words, 10.0, 5.0);
        let max_w = pt_to_sp(165.0);
        let lines = solve_knuth_plass(&items, |_| max_w, &BreakParams::ragged()).unwrap();
        assert_eq!(lines.len(), 2);
        // Line 1 should take 2 words ("alpha bravo" -> items[0..3]) instead of 3 ("alpha bravo delta").
        assert_eq!(lines[0].start, 0);
        assert_eq!(lines[0].end, 3);
        assert_eq!(lines[1].start, 4);
    }

    #[test]
    fn balance_evens_out_two_line_heading() {
        // 6 equal-width words of 40pt + 5pt space in 230pt width:
        // Minimum lines = 2 (max 5 words fit on line 1 = 220pt, leaving 1 word = 40pt on line 2).
        // Balanced should split 3 + 3 words (130pt each)!
        let words = ["four", "four", "four", "four", "four", "four"];
        let items = latin_words_to_items(&words, 10.0, 5.0);
        let max_w = pt_to_sp(230.0);
        let lines = solve_balanced(&items, |_| max_w, &BreakParams::ragged()).unwrap();
        assert_eq!(lines.len(), 2);
        let line0_boxes = items[lines[0].start..lines[0].end]
            .iter()
            .filter(|i| matches!(i, BreakItem::Box { .. }))
            .count();
        let line1_boxes = items[lines[1].start..lines[1].end]
            .iter()
            .filter(|i| matches!(i, BreakItem::Box { .. }))
            .count();
        assert_eq!(line0_boxes, 3);
        assert_eq!(line1_boxes, 3);
    }

    #[test]
    fn kinsoku_inf_penalty_forbids_break_before_closing_mark() {
        // CJK chars (10pt each), with INF_PENALTY before '。' (index 4).
        let mut items = Vec::new();
        for i in 0..4 {
            if i > 0 {
                items.push(BreakItem::glue(0.0, 1.5, 0.0, GlueTier::Ideograph));
            }
            items.push(BreakItem::r#box(10.0));
        }
        // Forbid break before final '。' (only INF_PENALTY, no Glue).
        items.push(BreakItem::penalty(0.0, INF_PENALTY, false));
        items.push(BreakItem::r#box(10.0));
        items.extend_from_slice(&BreakItem::paragraph_end_items());

        // Width 40pt fits 4 chars, so '。' cannot start line 2; break must move earlier.
        let lines = solve_knuth_plass(&items, |_| pt_to_sp(40.0), &BreakParams::ragged()).unwrap();
        assert_eq!(lines.len(), 2);
        // Line 2 must contain at least 2 boxes (the pushed-out char + '。').
        let line1_boxes = items[lines[1].start..lines[1].end]
            .iter()
            .filter(|i| matches!(i, BreakItem::Box { .. }))
            .count();
        assert!(line1_boxes >= 2, "must not strand '。' alone at line start");
    }

    #[test]
    fn oversized_unbreakable_box_returns_none_for_safe_fallback() {
        let mut items = vec![BreakItem::r#box(200.0)];
        items.extend_from_slice(&BreakItem::paragraph_end_items());
        let res = solve_knuth_plass(&items, |_| pt_to_sp(100.0), &BreakParams::default());
        assert!(res.is_none());
    }
}
