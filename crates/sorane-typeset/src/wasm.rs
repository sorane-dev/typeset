// SPDX-License-Identifier: MIT OR Apache-2.0

//! `wasm-bindgen` bindings and JSON option parsers for browser and edge WASM execution.
//!
//! All font bytes are passed explicitly through `WasmFontBundle` on `wasm32-unknown-unknown`
//! so execution stays deterministic and free of system font scanning.

use base64::Engine as _;
use serde::Deserialize;

use crate::{
    epub::{EpubAsset, EpubOptions, EpubWritingMode},
    font::FontRole,
    pdf::{PdfMetadata, PdfOptions, PdfStandard, PrepressOptions},
};

const fn default_true() -> bool {
    true
}

/// JSON-deserializable PDF export options accepted by the WASM API.
#[derive(Debug, Clone, Deserialize)]
pub struct WasmPdfOptions {
    /// Document title embedded in PDF metadata.
    #[serde(default)]
    pub title: Option<String>,
    /// RFC 3066 document language tag (e.g. `"ja"`, `"en"`).
    #[serde(default)]
    pub lang: Option<String>,
    /// Emit Tagged PDF structure tree (`/StructTreeRoot`). Defaults to `true`.
    #[serde(default = "default_true")]
    pub tagged: bool,
    /// Optional archival/accessibility/prepress conformance standard
    /// (`"default"`, `"pdf-a2b"`, `"pdf-a4"`, `"pdf-x4"`, `"pdf-ua1"`, or `"pdf-a2b-ua1"`).
    #[serde(default)]
    pub standard: Option<String>,
    /// Emit clickable PDF link annotations. Defaults to `true`.
    #[serde(default = "default_true")]
    pub enable_links: bool,
    /// Optional base64-encoded 4-channel CMYK ICC profile bytes for `pdf-x4` or CMYK PDF/A.
    #[serde(default)]
    pub cmyk_profile_base64: Option<String>,
    /// Optional ICC OutputConditionIdentifier name for `pdf-x4` `/OutputIntents`.
    #[serde(default)]
    pub output_intent_name: Option<String>,
}

impl Default for WasmPdfOptions {
    fn default() -> Self {
        Self {
            title: None,
            lang: None,
            tagged: true,
            standard: None,
            enable_links: true,
            cmyk_profile_base64: None,
            output_intent_name: None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct WasmPdfOptionsPayload {
    #[serde(flatten)]
    base: WasmPdfOptions,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    creator: Option<String>,
    #[serde(default)]
    document_id: Option<String>,
    #[serde(default)]
    page_layout: Option<String>,
    #[serde(default)]
    prepress: Option<PrepressOptions>,
}

/// Parse a string role name into a [`FontRole`].
///
/// Accepted values (case-insensitive, `-` / `_` interchangeable):
/// `regular`, `bold`, `italic`, `bold-italic` (`bold_italic`), `mono`,
/// and `cjk` (`cjk-fallback`, `cjk_fallback`).
pub fn parse_font_role(role: &str) -> Result<FontRole, String> {
    match role.trim().to_ascii_lowercase().as_str() {
        "regular" => Ok(FontRole::Regular),
        "bold" => Ok(FontRole::Bold),
        "italic" => Ok(FontRole::Italic),
        "bold-italic" | "bold_italic" | "bolditalic" => Ok(FontRole::BoldItalic),
        "mono" | "monospace" => Ok(FontRole::Mono),
        "cjk" | "cjk-fallback" | "cjk_fallback" => Ok(FontRole::CjkFallback),
        other => Err(format!(
            "unknown font role {other:?}; expected regular, bold, italic, bold-italic, mono, or cjk-fallback"
        )),
    }
}

/// Parse a PDF conformance standard identifier into a [`PdfStandard`].
pub fn parse_pdf_standard(raw: &str) -> Result<PdfStandard, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "default" => Ok(PdfStandard::Default),
        "pdf-a2b" | "pdf/a-2b" | "pdfa2b" => Ok(PdfStandard::PdfA2b),
        "pdf-a3b" | "pdf/a-3b" | "pdfa3b" => Ok(PdfStandard::PdfA3b),
        "pdf-a4" | "pdf/a-4" | "pdfa4" => Ok(PdfStandard::PdfA4),
        "pdf-x4" | "pdf/x-4" | "pdfx4" => Ok(PdfStandard::PdfX4),
        "pdf-x6" | "pdf/x-6" | "pdfx6" => Ok(PdfStandard::PdfX6),
        "pdf-ua1" | "pdf/ua-1" | "pdfua1" => Ok(PdfStandard::PdfUa1),
        "pdf-a2b-ua1" | "pdf/a-2b+ua-1" | "pdfa2b-ua1" | "pdfa2bua1" => Ok(PdfStandard::PdfA2bUa1),
        "pdf-a3b-ua1" | "pdf/a-3b+ua-1" | "pdfa3b-ua1" | "pdfa3bua1" => Ok(PdfStandard::PdfA3bUa1),
        other => Err(format!(
            "unknown PDF standard {other:?}; expected default, pdf-a2b, pdf-a3b, pdf-a4, pdf-x4, pdf-x6, pdf-ua1, pdf-a2b-ua1, or pdf-a3b-ua1"
        )),
    }
}

/// Parse optional JSON [`WasmPdfOptions`] into [`PdfOptions`].
pub fn parse_pdf_options_json(json: Option<&str>) -> Result<PdfOptions, String> {
    parse_pdf_options_and_metadata_json(json).map(|(opts, _)| opts)
}

/// Parse optional JSON PDF export options into both [`PdfOptions`] and [`PdfMetadata`].
pub fn parse_pdf_options_and_metadata_json(
    json: Option<&str>,
) -> Result<(PdfOptions, PdfMetadata), String> {
    parse_pdf_options_metadata_and_prepress_json(json).map(|(opts, meta, _)| (opts, meta))
}

/// Parse optional JSON PDF export options into [`PdfOptions`], [`PdfMetadata`], and
/// commercial offset [`PrepressOptions`] (including print marks, overprint, and imposition).
pub fn parse_pdf_options_metadata_and_prepress_json(
    json: Option<&str>,
) -> Result<(PdfOptions, PdfMetadata, PrepressOptions), String> {
    let Some(raw) = json.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((
            PdfOptions::default(),
            PdfMetadata::default(),
            PrepressOptions::default(),
        ));
    };
    let payload: WasmPdfOptionsPayload =
        serde_json::from_str(raw).map_err(|e| format!("invalid PDF options JSON: {e}"))?;
    let parsed = payload.base;
    let standard = match parsed.standard.as_deref() {
        Some(s) => parse_pdf_standard(s)?,
        None => PdfStandard::Default,
    };
    const MAX_ICC_PROFILE_BYTES: usize = 16 * 1024 * 1024;
    const MAX_ICC_BASE64_LEN: usize = (MAX_ICC_PROFILE_BYTES / 3 + 2) * 4;
    let cmyk_profile = match parsed.cmyk_profile_base64.as_deref().map(str::trim) {
        Some(b64) if !b64.is_empty() => {
            if b64.len() > MAX_ICC_BASE64_LEN {
                return Err(format!(
                    "cmyk_profile_base64 exceeds {MAX_ICC_PROFILE_BYTES} byte limit"
                ));
            }
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|e| format!("invalid base64 in cmyk_profile_base64: {e}"))?;
            if decoded.len() > MAX_ICC_PROFILE_BYTES {
                return Err(format!(
                    "decoded cmyk_profile exceeds {MAX_ICC_PROFILE_BYTES} byte limit"
                ));
            }
            Some(decoded)
        }
        _ => None,
    };
    let opts = PdfOptions {
        title: parsed.title,
        lang: parsed.lang,
        tagged: parsed.tagged,
        standard,
        enable_links: parsed.enable_links,
        cmyk_profile,
        output_intent_name: parsed.output_intent_name,
    };
    let mut meta = PdfMetadata::default();
    if let Some(a) = payload.author {
        meta = meta.with_author(a);
    }
    for a in payload.authors {
        meta = meta.with_author(a);
    }
    if let Some(s) = payload.subject {
        meta = meta.with_subject(s);
    }
    meta = meta.with_keywords(payload.keywords);
    if let Some(c) = payload.creator {
        meta = meta.with_creator(c);
    }
    if let Some(d) = payload.document_id {
        meta = meta.with_document_id(d);
    }
    if let Some(pl) = payload
        .page_layout
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let parsed_pl = crate::pdf::PdfPageLayout::parse(pl)?;
        meta = meta.with_page_layout(parsed_pl);
    }
    let prepress = payload.prepress.unwrap_or_default();
    Ok((opts, meta, prepress))
}

#[derive(Debug, Default, Deserialize)]
struct WasmEpubOptionsPayload {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    identifier: Option<String>,
    #[serde(default)]
    modified: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    publisher: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    subjects: Vec<String>,
    #[serde(default)]
    rights: Option<String>,
    #[serde(default)]
    writing_mode: Option<String>,
    #[serde(default = "default_true")]
    include_base_css: bool,
    #[serde(default = "default_true")]
    include_ncx: bool,
    #[serde(default)]
    toc_title: Option<String>,
    #[serde(default)]
    cover_image_base64: Option<String>,
    #[serde(default)]
    cover_media_type: Option<String>,
}

/// Parse an EPUB writing mode identifier into an [`EpubWritingMode`].
pub fn parse_epub_writing_mode(raw: &str) -> Result<EpubWritingMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => Ok(EpubWritingMode::Auto),
        "horizontal" | "horizontal-ltr" | "horizontal-tb" | "ltr" => {
            Ok(EpubWritingMode::HorizontalLtr)
        }
        "horizontal-rtl" | "rtl" => Ok(EpubWritingMode::HorizontalRtl),
        "vertical" | "vertical-rl" | "vrtl" => Ok(EpubWritingMode::VerticalRl),
        "vertical-lr" | "vltr" => Ok(EpubWritingMode::VerticalLr),
        other => Err(format!(
            "unknown EPUB writing mode {other:?}; expected auto, horizontal, vertical-rl, vertical-lr, or horizontal-rtl"
        )),
    }
}

/// Parse optional JSON EPUB export options into [`EpubOptions`].
pub fn parse_epub_options_json(json: Option<&str>) -> Result<EpubOptions, String> {
    let Some(raw) = json.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(EpubOptions::default());
    };
    let payload: WasmEpubOptionsPayload =
        serde_json::from_str(raw).map_err(|e| format!("invalid EPUB options JSON: {e}"))?;
    let writing_mode = match payload.writing_mode.as_deref() {
        Some(s) => parse_epub_writing_mode(s)?,
        None => EpubWritingMode::Auto,
    };
    let mut authors = Vec::new();
    let mut seen_authors = std::collections::BTreeSet::new();
    if let Some(a) = payload
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && seen_authors.insert(a.to_owned())
    {
        authors.push(a.to_owned());
    }
    for a in payload.authors {
        if authors.len() >= 256 {
            break;
        }
        let t = a.trim();
        if !t.is_empty() && seen_authors.insert(t.to_owned()) {
            authors.push(t.to_owned());
        }
    }
    let subjects: Vec<String> = payload
        .subjects
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .take(256)
        .collect();
    let cover_image = match payload.cover_image_base64.as_deref().map(str::trim) {
        Some(b64) if !b64.is_empty() => {
            const MAX_COVER_BYTES: usize = 16 * 1024 * 1024;
            const MAX_COVER_B64: usize = (MAX_COVER_BYTES / 3 + 2) * 4;
            if b64.len() > MAX_COVER_B64 {
                return Err(format!(
                    "cover_image_base64 exceeds {MAX_COVER_BYTES} byte limit"
                ));
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|e| format!("invalid base64 in cover_image_base64: {e}"))?;
            if bytes.is_empty() || bytes.len() > MAX_COVER_BYTES {
                return Err(format!(
                    "decoded cover image must be between 1 and {MAX_COVER_BYTES} bytes"
                ));
            }
            let raw_mime = payload
                .cover_media_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("image/png");
            let (mime, ext) = match raw_mime.to_ascii_lowercase().as_str() {
                "image/png" => ("image/png", "png"),
                "image/jpeg" | "image/jpg" => ("image/jpeg", "jpg"),
                "image/webp" => ("image/webp", "webp"),
                "image/gif" => ("image/gif", "gif"),
                "image/svg+xml" => ("image/svg+xml", "svg"),
                other => {
                    return Err(format!(
                        "unsupported cover_media_type {other:?}; expected image/png, image/jpeg, image/webp, image/gif, or image/svg+xml"
                    ));
                }
            };
            let bytes = if mime == "image/svg+xml" {
                crate::svg_compat::sanitize_svg_for_epub(&bytes)
                    .ok_or_else(|| "invalid or oversized SVG cover image".to_owned())?
            } else {
                bytes
            };
            Some(EpubAsset::new(format!("images/cover.{ext}"), mime, bytes))
        }
        _ => None,
    };
    Ok(EpubOptions {
        title: payload.title,
        lang: payload.lang,
        identifier: payload.identifier,
        modified: payload.modified,
        authors,
        publisher: payload.publisher,
        description: payload.description,
        subjects,
        rights: payload.rights,
        writing_mode,
        include_base_css: payload.include_base_css,
        include_ncx: payload.include_ncx,
        toc_title: payload.toc_title,
        cover_image,
        ..EpubOptions::default()
    })
}

#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
mod bindings {
    use std::collections::BTreeMap;

    use wasm_bindgen::prelude::*;

    use super::{
        parse_epub_options_json, parse_font_role, parse_pdf_options_metadata_and_prepress_json,
    };
    use crate::{
        ENGINE_VERSION, IR_SCHEMA_VERSION,
        epub::{render_html_to_epub, render_webpub_chapters_to_epub},
        font::FontBundle,
        layout::paginate_document,
        prepare_document,
        webpub::parse_webpub_manifest,
    };

    const MAX_WASM_FONT_BYTES: usize = 64 * 1024 * 1024;
    const MAX_WASM_BUNDLE_BYTES: usize = 256 * 1024 * 1024;
    const MAX_WASM_BUNDLE_FACES: usize = 128;

    /// Deterministic in-memory font bundle exposed to JavaScript / WebAssembly callers.
    #[wasm_bindgen]
    pub struct WasmFontBundle {
        inner: FontBundle,
        total_bytes: usize,
    }

    #[wasm_bindgen]
    impl WasmFontBundle {
        /// Create an empty font bundle.
        #[wasm_bindgen(constructor)]
        pub fn new() -> Self {
            Self {
                inner: FontBundle::new(),
                total_bytes: 0,
            }
        }

        /// Register raw TTF/OTF/TTC font bytes under the named role.
        #[wasm_bindgen(js_name = addFont)]
        pub fn add_font(
            &mut self,
            role: &str,
            bytes: &[u8],
            face_index: u32,
        ) -> Result<u32, JsError> {
            if self.inner.len() >= MAX_WASM_BUNDLE_FACES {
                return Err(JsError::new(&format!(
                    "WasmFontBundle exceeds {MAX_WASM_BUNDLE_FACES} face limit"
                )));
            }
            if bytes.is_empty() || bytes.len() > MAX_WASM_FONT_BYTES {
                return Err(JsError::new(&format!(
                    "font data must be between 1 and {MAX_WASM_FONT_BYTES} bytes"
                )));
            }
            let next_total = self
                .total_bytes
                .checked_add(bytes.len())
                .ok_or_else(|| JsError::new("WasmFontBundle total byte overflow"))?;
            if next_total > MAX_WASM_BUNDLE_BYTES {
                return Err(JsError::new(&format!(
                    "WasmFontBundle exceeds {MAX_WASM_BUNDLE_BYTES} byte cumulative limit"
                )));
            }
            let role = parse_font_role(role).map_err(|e| JsError::new(&e))?;
            let id = self
                .inner
                .add_font(role, bytes.to_vec(), face_index)
                .map_err(|e| JsError::new(&e.to_string()))?;
            self.total_bytes = next_total;
            Ok(id.0 as u32)
        }

        /// Register raw TTF/OTF/TTC font bytes under an explicit CSS `font-family` name.
        #[wasm_bindgen(js_name = addNamedFont)]
        pub fn add_named_font(
            &mut self,
            family: &str,
            weight: u16,
            italic: bool,
            bytes: &[u8],
            face_index: u32,
        ) -> Result<u32, JsError> {
            if self.inner.len() >= MAX_WASM_BUNDLE_FACES {
                return Err(JsError::new(&format!(
                    "WasmFontBundle exceeds {MAX_WASM_BUNDLE_FACES} face limit"
                )));
            }
            if bytes.is_empty() || bytes.len() > MAX_WASM_FONT_BYTES {
                return Err(JsError::new(&format!(
                    "font data must be between 1 and {MAX_WASM_FONT_BYTES} bytes"
                )));
            }
            let next_total = self
                .total_bytes
                .checked_add(bytes.len())
                .ok_or_else(|| JsError::new("WasmFontBundle total byte overflow"))?;
            if next_total > MAX_WASM_BUNDLE_BYTES {
                return Err(JsError::new(&format!(
                    "WasmFontBundle exceeds {MAX_WASM_BUNDLE_BYTES} byte cumulative limit"
                )));
            }
            let id = self
                .inner
                .add_named_font(family, weight, italic, bytes.to_vec(), face_index)
                .map_err(|e| JsError::new(&e.to_string()))?;
            self.total_bytes = next_total;
            Ok(id.0 as u32)
        }

        /// Return the number of registered font faces.
        pub fn len(&self) -> usize {
            self.inner.len()
        }

        /// Return whether the bundle contains no font faces.
        #[wasm_bindgen(js_name = isEmpty)]
        pub fn is_empty(&self) -> bool {
            self.inner.is_empty()
        }
    }

    impl Default for WasmFontBundle {
        fn default() -> Self {
            Self::new()
        }
    }

    /// Return the `sorane-typeset` engine version string.
    #[wasm_bindgen(js_name = engineVersion)]
    pub fn engine_version_js() -> String {
        ENGINE_VERSION.to_owned()
    }

    /// Return the stable `FragmentTree` IR schema version number.
    #[wasm_bindgen(js_name = irSchemaVersion)]
    pub fn ir_schema_version_js() -> u32 {
        IR_SCHEMA_VERSION
    }

    /// Render HTML5 + optional extra CSS directly into deterministic PDF bytes.
    #[wasm_bindgen(js_name = renderHtmlToPdf)]
    pub fn render_html_to_pdf_js(
        html: &str,
        extra_css: Option<String>,
        fonts: &WasmFontBundle,
        options_json: Option<String>,
    ) -> Result<Vec<u8>, JsError> {
        let (pdf_opts, pdf_meta, prepress) =
            parse_pdf_options_metadata_and_prepress_json(options_json.as_deref())
                .map_err(|e| JsError::new(&e))?;
        let css_slices: Vec<&str> = extra_css
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .into_iter()
            .collect();
        let (_tree, pdf_bytes) = crate::render_html_to_pdf_with_prepress(
            html,
            &css_slices,
            &fonts.inner,
            &pdf_opts,
            &pdf_meta,
            &prepress,
        )
        .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(pdf_bytes)
    }

    /// Run commercial offset prepress preflight (GWG 2022 + ISO 15930-7 PDF/X-4 structural audit)
    /// on HTML5 + optional extra CSS and return the structured [`crate::pdf::PreflightReport`] as JSON.
    #[wasm_bindgen(js_name = preflightHtmlToJson)]
    pub fn preflight_html_to_json_js(
        html: &str,
        extra_css: Option<String>,
        fonts: &WasmFontBundle,
        options_json: Option<String>,
    ) -> Result<String, JsError> {
        let (pdf_opts, pdf_meta, prepress) =
            parse_pdf_options_metadata_and_prepress_json(options_json.as_deref())
                .map_err(|e| JsError::new(&e))?;
        let css_slices: Vec<&str> = extra_css
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .into_iter()
            .collect();
        let doc = prepare_document(html, &css_slices);
        let effective_fonts = fonts.inner.effective_for_stylesheet(&doc.stylesheet);
        let tree =
            paginate_document(&doc, &effective_fonts).map_err(|e| JsError::new(&e.to_string()))?;
        let mut non_strict = prepress.clone();
        non_strict.strict_preflight = false;
        let report = match crate::pdf::render_pdf_with_prepress(
            &tree,
            &effective_fonts,
            &pdf_opts,
            &pdf_meta,
            &non_strict,
        ) {
            Ok(pdf_bytes) => crate::pdf::preflight_pdf(&tree, &pdf_bytes, &pdf_opts, &prepress),
            Err(_) => crate::pdf::preflight_fragment_tree(&tree, &pdf_opts, &prepress),
        };
        serde_json::to_string(&report).map_err(|e| JsError::new(&e.to_string()))
    }

    /// Run commercial offset prepress preflight and return a standalone HTML certificate.
    #[wasm_bindgen(js_name = preflightHtmlToHtmlReport)]
    pub fn preflight_html_to_html_report_js(
        html: &str,
        extra_css: Option<String>,
        fonts: &WasmFontBundle,
        options_json: Option<String>,
    ) -> Result<String, JsError> {
        let (pdf_opts, pdf_meta, prepress) =
            parse_pdf_options_metadata_and_prepress_json(options_json.as_deref())
                .map_err(|e| JsError::new(&e))?;
        let css_slices: Vec<&str> = extra_css
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .into_iter()
            .collect();
        let doc = prepare_document(html, &css_slices);
        let effective_fonts = fonts.inner.effective_for_stylesheet(&doc.stylesheet);
        let tree =
            paginate_document(&doc, &effective_fonts).map_err(|e| JsError::new(&e.to_string()))?;
        let mut non_strict = prepress.clone();
        non_strict.strict_preflight = false;
        let report = match crate::pdf::render_pdf_with_prepress(
            &tree,
            &effective_fonts,
            &pdf_opts,
            &pdf_meta,
            &non_strict,
        ) {
            Ok(pdf_bytes) => crate::pdf::preflight_pdf(&tree, &pdf_bytes, &pdf_opts, &prepress),
            Err(_) => crate::pdf::preflight_fragment_tree(&tree, &pdf_opts, &prepress),
        };
        Ok(crate::pdf::preflight_report_to_html(&report))
    }

    /// Paginate two HTML5 editions and return their structured [`crate::diff::DocumentDiffReport`] JSON.
    #[wasm_bindgen(js_name = diffHtmlToJson)]
    pub fn diff_html_to_json_js(
        old_html: &str,
        new_html: &str,
        extra_css: Option<String>,
        fonts: &WasmFontBundle,
    ) -> Result<String, JsError> {
        let css_slices: Vec<&str> = extra_css
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .into_iter()
            .collect();
        let old_doc = prepare_document(old_html, &css_slices);
        let new_doc = prepare_document(new_html, &css_slices);
        let old_fonts = fonts.inner.effective_for_stylesheet(&old_doc.stylesheet);
        let new_fonts = fonts.inner.effective_for_stylesheet(&new_doc.stylesheet);
        let old_tree =
            paginate_document(&old_doc, &old_fonts).map_err(|e| JsError::new(&e.to_string()))?;
        let new_tree =
            paginate_document(&new_doc, &new_fonts).map_err(|e| JsError::new(&e.to_string()))?;
        let report = crate::diff::diff_fragment_trees(&old_tree, &new_tree);
        serde_json::to_string(&report).map_err(|e| JsError::new(&e.to_string()))
    }

    /// Paginate HTML5 and return commercial book structure / signature plan diagnostics JSON.
    #[wasm_bindgen(js_name = analyzeBookStructureToJson)]
    pub fn analyze_book_structure_to_json_js(
        html: &str,
        extra_css: Option<String>,
        fonts: &WasmFontBundle,
        signature_pages: Option<u32>,
    ) -> Result<String, JsError> {
        let css_slices: Vec<&str> = extra_css
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .into_iter()
            .collect();
        let doc = prepare_document(html, &css_slices);
        let effective_fonts = fonts.inner.effective_for_stylesheet(&doc.stylesheet);
        let tree =
            paginate_document(&doc, &effective_fonts).map_err(|e| JsError::new(&e.to_string()))?;
        let report = tree.analyze_book_structure(signature_pages.unwrap_or(16) as usize);
        serde_json::to_string(&report).map_err(|e| JsError::new(&e.to_string()))
    }

    /// Lay out HTML5 + optional extra CSS and return the serialized [`crate::layout::FragmentTree`] JSON.
    #[wasm_bindgen(js_name = renderHtmlToFragmentJson)]
    pub fn render_html_to_fragment_json_js(
        html: &str,
        extra_css: Option<String>,
        fonts: &WasmFontBundle,
    ) -> Result<String, JsError> {
        let css_slices: Vec<&str> = extra_css
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .into_iter()
            .collect();
        let doc = prepare_document(html, &css_slices);
        let effective_fonts = fonts.inner.effective_for_stylesheet(&doc.stylesheet);
        let tree =
            paginate_document(&doc, &effective_fonts).map_err(|e| JsError::new(&e.to_string()))?;
        serde_json::to_string(&tree).map_err(|e| JsError::new(&e.to_string()))
    }

    /// Concatenate an in-memory Web Publication Manifest (`publication.json`) and its resource map
    /// (`{ "relative/path": "content" }`) into a single unified PDF.
    #[wasm_bindgen(js_name = renderWebPubToPdf)]
    pub fn render_webpub_to_pdf_js(
        manifest_json: &str,
        resources_json: &str,
        fonts: &WasmFontBundle,
        options_json: Option<String>,
    ) -> Result<Vec<u8>, JsError> {
        let (pdf_opts, pdf_meta, prepress) =
            parse_pdf_options_metadata_and_prepress_json(options_json.as_deref())
                .map_err(|e| JsError::new(&e))?;
        let manifest =
            parse_webpub_manifest(manifest_json).map_err(|e| JsError::new(&e.to_string()))?;
        if manifest.reading_order.len() > crate::webpub::MAX_WEBPUB_CHAPTERS {
            return Err(JsError::new(&format!(
                "publication readingOrder exceeds {} chapters",
                crate::webpub::MAX_WEBPUB_CHAPTERS
            )));
        }
        if manifest.resources.len() > crate::webpub::MAX_WEBPUB_RESOURCES {
            return Err(JsError::new(&format!(
                "publication resources exceed {} entries",
                crate::webpub::MAX_WEBPUB_RESOURCES
            )));
        }
        let resources: BTreeMap<String, String> = serde_json::from_str(resources_json)
            .map_err(|e| JsError::new(&format!("invalid resources JSON: {e}")))?;

        let lookup = |url: &str| -> Option<&String> {
            let trimmed = url.trim();
            let norm = trimmed.strip_prefix("./").unwrap_or(trimmed);
            resources.get(trimmed).or_else(|| resources.get(norm))
        };

        let mut resource_css: Vec<&str> = Vec::new();
        for res in &manifest.resources {
            if !res.url.to_ascii_lowercase().ends_with(".css") {
                continue;
            }
            let content = lookup(&res.url)
                .ok_or_else(|| JsError::new(&format!("missing CSS resource: {}", res.url)))?;
            resource_css.push(content.as_str());
        }

        let mut chapters: Vec<(String, String)> = Vec::with_capacity(manifest.reading_order.len());
        let mut total_chapter_bytes = 0usize;
        for item in &manifest.reading_order {
            let html = lookup(&item.url)
                .ok_or_else(|| JsError::new(&format!("missing chapter resource: {}", item.url)))?;
            total_chapter_bytes = total_chapter_bytes.saturating_add(html.len());
            if total_chapter_bytes > crate::webpub::MAX_WEBPUB_TOTAL_TEXT_BYTES {
                return Err(JsError::new(&format!(
                    "publication chapters exceed {} byte cumulative limit",
                    crate::webpub::MAX_WEBPUB_TOTAL_TEXT_BYTES
                )));
            }
            chapters.push((item.url.clone(), html.clone()));
        }

        let (_tree, pdf_bytes) = crate::webpub::render_webpub_chapters_to_pdf_with_prepress(
            &manifest,
            &chapters,
            &resource_css,
            &fonts.inner,
            &pdf_opts,
            &pdf_meta,
            &prepress,
        )
        .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(pdf_bytes)
    }

    /// Convert HTML5 + optional extra CSS directly into deterministic EPUB 3.3 bytes (no fonts required).
    #[wasm_bindgen(js_name = renderHtmlToEpub)]
    pub fn render_html_to_epub_js(
        html: &str,
        extra_css: Option<String>,
        options_json: Option<String>,
    ) -> Result<Vec<u8>, JsError> {
        let epub_opts =
            parse_epub_options_json(options_json.as_deref()).map_err(|e| JsError::new(&e))?;
        let css_slices: Vec<&str> = extra_css
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .into_iter()
            .collect();
        render_html_to_epub(html, &css_slices, &epub_opts).map_err(|e| JsError::new(&e.to_string()))
    }

    /// Package an in-memory Web Publication Manifest (`publication.json`) and its resource map
    /// (`{ "relative/path": "content" }`) directly into deterministic EPUB 3.3 bytes.
    #[wasm_bindgen(js_name = renderWebPubToEpub)]
    pub fn render_webpub_to_epub_js(
        manifest_json: &str,
        resources_json: &str,
        options_json: Option<String>,
    ) -> Result<Vec<u8>, JsError> {
        let epub_opts =
            parse_epub_options_json(options_json.as_deref()).map_err(|e| JsError::new(&e))?;
        let manifest =
            parse_webpub_manifest(manifest_json).map_err(|e| JsError::new(&e.to_string()))?;
        if manifest.reading_order.len() > crate::webpub::MAX_WEBPUB_CHAPTERS {
            return Err(JsError::new(&format!(
                "publication readingOrder exceeds {} chapters",
                crate::webpub::MAX_WEBPUB_CHAPTERS
            )));
        }
        if manifest.resources.len() > crate::webpub::MAX_WEBPUB_RESOURCES {
            return Err(JsError::new(&format!(
                "publication resources exceed {} entries",
                crate::webpub::MAX_WEBPUB_RESOURCES
            )));
        }
        let resources: BTreeMap<String, String> = serde_json::from_str(resources_json)
            .map_err(|e| JsError::new(&format!("invalid resources JSON: {e}")))?;

        let lookup = |url: &str| -> Option<&String> {
            let trimmed = url.trim();
            let norm = trimmed.strip_prefix("./").unwrap_or(trimmed);
            resources.get(trimmed).or_else(|| resources.get(norm))
        };

        let mut resource_css: Vec<&str> = Vec::new();
        for res in &manifest.resources {
            if !res.url.to_ascii_lowercase().ends_with(".css") {
                continue;
            }
            let content = lookup(&res.url)
                .ok_or_else(|| JsError::new(&format!("missing CSS resource: {}", res.url)))?;
            resource_css.push(content.as_str());
        }

        let mut chapters: Vec<(String, String)> = Vec::with_capacity(manifest.reading_order.len());
        let mut total_chapter_bytes = 0usize;
        for item in &manifest.reading_order {
            let html = lookup(&item.url)
                .ok_or_else(|| JsError::new(&format!("missing chapter resource: {}", item.url)))?;
            total_chapter_bytes = total_chapter_bytes.saturating_add(html.len());
            if total_chapter_bytes > crate::webpub::MAX_WEBPUB_TOTAL_TEXT_BYTES {
                return Err(JsError::new(&format!(
                    "publication chapters exceed {} byte cumulative limit",
                    crate::webpub::MAX_WEBPUB_TOTAL_TEXT_BYTES
                )));
            }
            chapters.push((item.url.clone(), html.clone()));
        }

        render_webpub_chapters_to_epub(&manifest, &chapters, &resource_css, &epub_opts)
            .map_err(|e| JsError::new(&e.to_string()))
    }
}

#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
pub use bindings::*;
