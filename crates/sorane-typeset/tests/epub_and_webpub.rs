// SPDX-License-Identifier: MIT OR Apache-2.0

//! Consolidated `epub_and_webpub` integration test harness.

mod common;

#[path = "epub_and_webpub/bunsen_publication_features.rs"]
mod bunsen_publication_features;
#[path = "epub_and_webpub/epub_publishing.rs"]
mod epub_publishing;
#[path = "epub_and_webpub/gov_xml_pdf_pipeline.rs"]
mod gov_xml_pdf_pipeline;
#[path = "epub_and_webpub/phase21_book_readiness.rs"]
mod phase21_book_readiness;
#[path = "epub_and_webpub/phase23_heading_numbering_and_toc.rs"]
mod phase23_heading_numbering_and_toc;
#[path = "epub_and_webpub/phase5_commercial_webpub.rs"]
mod phase5_commercial_webpub;
