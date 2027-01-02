// SPDX-License-Identifier: MIT OR Apache-2.0

//! Consolidated `jlreq_and_ja` integration test harness.

mod common;

#[path = "jlreq_and_ja/catalog_specimen.rs"]
mod catalog_specimen;
#[path = "jlreq_and_ja/jlreq_advanced_polish.rs"]
mod jlreq_advanced_polish;
#[path = "jlreq_and_ja/jlreq_kihon_hanmen_grid.rs"]
mod jlreq_kihon_hanmen_grid;
#[path = "jlreq_and_ja/jlreq_line_composition.rs"]
mod jlreq_line_composition;
#[path = "jlreq_and_ja/jlreq_opentype_spread_modern_fonts.rs"]
mod jlreq_opentype_spread_modern_fonts;
#[path = "jlreq_and_ja/jlreq_parity_ruby_warichu_hashira.rs"]
mod jlreq_parity_ruby_warichu_hashira;
#[path = "jlreq_and_ja/legislation.rs"]
mod legislation;
#[path = "jlreq_and_ja/phase11_jlreq_and_preview.rs"]
mod phase11_jlreq_and_preview;
#[path = "jlreq_and_ja/phase14_jlreq_gcpm_counters.rs"]
mod phase14_jlreq_gcpm_counters;
#[path = "jlreq_and_ja/phase15_counter_style_target_text_hruby.rs"]
mod phase15_counter_style_target_text_hruby;
#[path = "jlreq_and_ja/phase17_v06_jlreq_and_hyphens.rs"]
mod phase17_v06_jlreq_and_hyphens;
#[path = "jlreq_and_ja/phase4_vertical_ja.rs"]
mod phase4_vertical_ja;
#[path = "jlreq_and_ja/v11_step2_tables_vertical_jlreq.rs"]
mod v11_step2_tables_vertical_jlreq;
#[path = "jlreq_and_ja/v12_track2_vertical_sidenote_pdfua_table.rs"]
mod v12_track2_vertical_sidenote_pdfua_table;
