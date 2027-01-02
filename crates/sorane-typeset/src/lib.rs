// SPDX-License-Identifier: MIT OR Apache-2.0

//! Pure Rust CSS Paged Media parsing, cascade, pagination, and PDF rendering engine.
//!
//! Pipeline stages:
//!
//! 1. [`dom`]: Arena-backed, deterministic HTML5 DOM parsed via `html5ever`.
//! 2. [`css`]: CSS Paged Media / GCPM stylesheet, value, and selector parser built on `cssparser`.
//! 3. [`style`]: Print cascade, logical-axis normalization, pseudo-elements, and `@page` resolution.
//! 4. [`box_tree`]: Fragmentation-ready [`box_tree::LogicalBoxTree`] lowering.
//! 5. [`font`], [`ja`], [`inline`], & [`vertical`]: Deterministic explicit font bundle, `harfrust` shaping, IVS/UAX #50/JLREQ, and horizontal/vertical line breaking.
//! 6. [`layout`]: Horizontal & `vertical-rl` Fragmentation-First paginator with multi-column, page floats, and footnotes producing a [`layout::FragmentTree`].
//! 7. [`pdf`]: `krilla` + `krilla-svg` Tagged PDF backend with commercial print boxes/marks (`bleed`/`marks`), CMYK/spot colors, clickable links, and PDF/A-2b / PDF/UA-1 validators.
//! 8. [`epub`]: Pure Rust EPUB 3.3 publishing backend supporting both reflowable technical books and Japanese vertical writing (`vertical-rl` / `vertical-lr`).
//! 9. [`webpub`]: Multi-chapter W3C / Vivliostyle Web Publication Manifest (`publication.json`) concatenation.
//! 10. [`wasm`]: `wasm-bindgen` bindings and option parsers for browser/edge execution.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod bidi;
pub mod box_tree;
pub mod catalog;
pub mod counter_style;
pub mod css;
pub mod diff;
pub mod dom;
pub mod epub;
pub mod font;
pub mod inline;
pub mod ja;
pub mod layout;
pub mod linebreak;
pub mod math;
pub mod pdf;
pub mod style;
pub(crate) mod svg_compat;
pub(crate) mod util;
pub mod vertical;
pub mod wasm;
pub mod webpub;

use std::fmt;

use serde::Serialize;

use crate::{
    box_tree::{LogicalBoxTree, build_box_tree},
    css::{Stylesheet, parse_stylesheet},
    dom::{Dom, parse_html},
    font::FontBundle,
    layout::{FragmentTree, paginate_document},
    pdf::{PdfMetadata, PdfOptions},
    style::{PageMasterSet, WritingMode, compute_styles},
};

/// Stable schema version of the serialized [`FragmentTree`] intermediate representation.
pub const IR_SCHEMA_VERSION: u32 = 1;

/// Crate package version string of the `sorane-typeset` engine.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Errors returned by font loading, layout, PDF/EPUB serialization, or WebPub loading.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypesetError {
    /// Failed to parse or register a font face.
    FontLoad(String),
    /// Layout or PDF rendering was requested with an empty [`FontBundle`].
    NoFontsLoaded,
    /// Failed to encode the output PDF via `krilla`.
    PdfEncode(String),
    /// Failed to encode or package the output EPUB 3.3 archive.
    EpubEncode(String),
    /// Failed to decode or parse an embedded SVG asset.
    SvgDecode(String),
    /// Failed to parse or read a Web Publication manifest or chapter resource.
    WebPub(String),
}

impl fmt::Display for TypesetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FontLoad(msg) => write!(f, "font error: {msg}"),
            Self::NoFontsLoaded => write!(f, "font bundle is empty"),
            Self::PdfEncode(msg) => write!(f, "PDF encode error: {msg}"),
            Self::EpubEncode(msg) => write!(f, "EPUB encode error: {msg}"),
            Self::SvgDecode(msg) => write!(f, "SVG decode error: {msg}"),
            Self::WebPub(msg) => write!(f, "webpub error: {msg}"),
        }
    }
}

impl std::error::Error for TypesetError {}

/// Prepared typesetting intermediate representation ready for Phase 2+ pagination and rendering.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TypesetDocument {
    /// Parsed arena HTML5 DOM.
    pub dom: Dom,
    /// Merged print stylesheet extracted from embedded `style` elements and `extra_css`.
    pub stylesheet: Stylesheet,
    /// Parsed `@page` rule set supporting `:first`, `:left`, `:right`, `:blank`, and named pages.
    pub page_masters: PageMasterSet,
    /// Fragmentation-ready logical box tree.
    pub box_tree: LogicalBoxTree,
    /// Root document writing mode governing page progression (`ltr` vs `rtl`).
    pub reading_progression: WritingMode,
    /// Declared document language from root `html` `lang` attribute, if present.
    pub lang: Option<String>,
}

/// Parse an HTML5 document and optional external CSS stylesheets into a [`TypesetDocument`].
///
/// # Examples
///
/// ```
/// use sorane_typeset::{prepare_document, style::WritingMode};
///
/// let doc = prepare_document(
///     r#"<!doctype html><html lang="ja"><body><p>縦組テスト</p></body></html>"#,
///     &["@page { size: A5; margin: 16mm; } body { writing-mode: vertical-rl; }"],
/// );
/// assert_eq!(doc.lang.as_deref(), Some("ja"));
/// assert_eq!(doc.reading_progression, WritingMode::VerticalRl);
/// assert!(!doc.box_tree.boxes.is_empty());
/// ```
pub fn prepare_document(html: &str, extra_css: &[&str]) -> TypesetDocument {
    let dom = parse_html(html);
    let lang = dom.lang().map(str::to_owned);

    let mut stylesheet = Stylesheet::default();
    for css_text in dom.extract_style_texts() {
        stylesheet.merge(parse_stylesheet(&css_text));
    }
    for css_text in extra_css {
        stylesheet.merge(parse_stylesheet(css_text));
    }

    let styled = compute_styles(&dom, &stylesheet);
    let doc_wm = dom
        .document_element()
        .map(|id| styled.style(id).writing_mode)
        .unwrap_or(WritingMode::HorizontalTb);
    let reading_progression = if doc_wm.is_vertical() {
        doc_wm
    } else {
        dom.body_element()
            .map(|id| styled.style(id).writing_mode)
            .filter(|wm| wm.is_vertical())
            .unwrap_or(doc_wm)
    };
    let (root_vars, root_fs) = dom
        .document_element()
        .map(|id| {
            let st = styled.style(id);
            (st.custom_properties.clone(), st.font_size_pt)
        })
        .unwrap_or_else(|| (std::collections::BTreeMap::new(), 12.0));
    let page_masters =
        PageMasterSet::from_stylesheet_with_root_context(&stylesheet, root_vars, root_fs);
    let box_tree = build_box_tree(&dom, &styled);

    TypesetDocument {
        dom,
        stylesheet,
        page_masters,
        box_tree,
        reading_progression,
        lang,
    }
}

/// End-to-end convenience entry point converting HTML5 + CSS directly into a [`FragmentTree`] and PDF bytes.
///
/// Automatically extracts `<meta name="author"|"description"|"keywords"|"generator">` fallback
/// metadata from the HTML document head.
pub fn render_html_to_pdf(
    html: &str,
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_html_to_pdf_with_metadata(html, extra_css, fonts, pdf_options, &PdfMetadata::default())
}

/// End-to-end entry point converting HTML5 + CSS into a [`FragmentTree`] and PDF bytes with
/// explicit [`PdfMetadata`] overrides (falling back to HTML `<meta>` tags when fields are unset).
pub fn render_html_to_pdf_with_metadata(
    html: &str,
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    render_html_to_pdf_with_prepress(
        html,
        extra_css,
        fonts,
        pdf_options,
        metadata,
        &crate::pdf::PrepressOptions::default(),
    )
}

/// End-to-end entry point converting HTML5 + CSS into a [`FragmentTree`] and PDF bytes with
/// explicit [`PdfMetadata`] and commercial offset [`crate::pdf::PrepressOptions`].
pub fn render_html_to_pdf_with_prepress(
    html: &str,
    extra_css: &[&str],
    fonts: &FontBundle,
    pdf_options: &PdfOptions,
    metadata: &PdfMetadata,
    prepress: &crate::pdf::PrepressOptions,
) -> Result<(FragmentTree, Vec<u8>), TypesetError> {
    let doc = prepare_document(html, extra_css);
    let effective_fonts = fonts.effective_for_stylesheet(&doc.stylesheet);
    let tree = paginate_document(&doc, &effective_fonts)?;
    let effective_opts = pdf_options.clone().with_document_defaults(&doc);
    let dom_meta = PdfMetadata::from_dom(&doc.dom);
    let effective_meta = metadata.clone().with_fallback(&dom_meta);
    let pdf_bytes = crate::pdf::render_pdf_with_prepress(
        &tree,
        &effective_fonts,
        &effective_opts,
        &effective_meta,
        prepress,
    )?;
    Ok((tree, pdf_bytes))
}
