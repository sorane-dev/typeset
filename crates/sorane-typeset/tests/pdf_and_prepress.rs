// SPDX-License-Identifier: MIT OR Apache-2.0

//! Consolidated `pdf_and_prepress` integration test harness.

mod common;

#[path = "pdf_and_prepress/commercial_cover_and_typography.rs"]
mod commercial_cover_and_typography;
#[path = "pdf_and_prepress/commercial_publishing_v17.rs"]
mod commercial_publishing_v17;
#[path = "pdf_and_prepress/phase12_audit_and_gate5.rs"]
mod phase12_audit_and_gate5;
#[path = "pdf_and_prepress/phase19_v08_varfonts_standards_index_bidi.rs"]
mod phase19_v08_varfonts_standards_index_bidi;
#[path = "pdf_and_prepress/phase2_pdf_mvp.rs"]
mod phase2_pdf_mvp;
#[path = "pdf_and_prepress/prepress_pdfx4.rs"]
mod prepress_pdfx4;
#[path = "pdf_and_prepress/step3_editorial_and_pdf_features.rs"]
mod step3_editorial_and_pdf_features;
#[path = "pdf_and_prepress/v11_standards_and_quality_audit.rs"]
mod v11_standards_and_quality_audit;
#[path = "pdf_and_prepress/v12_spec_pdf_quality.rs"]
mod v12_spec_pdf_quality;
