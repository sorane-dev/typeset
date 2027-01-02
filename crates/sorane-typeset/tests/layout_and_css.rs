// SPDX-License-Identifier: MIT OR Apache-2.0

//! Consolidated `layout_and_css` integration test harness.

mod common;

#[path = "layout_and_css/phase10_mathml_2d.rs"]
mod phase10_mathml_2d;
#[path = "layout_and_css/phase13_opentype_math.rs"]
mod phase13_opentype_math;
#[path = "layout_and_css/phase16_knuth_plass_and_opentype.rs"]
mod phase16_knuth_plass_and_opentype;
#[path = "layout_and_css/phase18_v07_expressiveness_math_and_comparison.rs"]
mod phase18_v07_expressiveness_math_and_comparison;
#[path = "layout_and_css/phase1b_conformance.rs"]
mod phase1b_conformance;
#[path = "layout_and_css/phase3_tables_footnotes_convergence.rs"]
mod phase3_tables_footnotes_convergence;
#[path = "layout_and_css/phase6_visual_polish.rs"]
mod phase6_visual_polish;
#[path = "layout_and_css/phase7_expressiveness.rs"]
mod phase7_expressiveness;
#[path = "layout_and_css/phase8_fonts_and_highlight.rs"]
mod phase8_fonts_and_highlight;
#[path = "layout_and_css/phase9_pagination_sizing.rs"]
mod phase9_pagination_sizing;
#[path = "layout_and_css/step2_typesetting_expressiveness.rs"]
mod step2_typesetting_expressiveness;
#[path = "layout_and_css/v12_track1_css_fidelity.rs"]
mod v12_track1_css_fidelity;
#[path = "layout_and_css/v12_track3_spec_conformance.rs"]
mod v12_track3_spec_conformance;
