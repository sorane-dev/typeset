// SPDX-License-Identifier: MIT OR Apache-2.0

//! `wasm-bindgen` bindings and JSON option parsers for browser and edge WASM execution.
//!
//! All font bytes are passed explicitly through `WasmFontBundle` on `wasm32-unknown-unknown`
//! so execution stays deterministic and free of system font scanning.

use base64::Engine as _;
use serde::Deserialize;

use crate::{
    font::FontRole,
    pdf::{PdfMetadata, PdfOptions, PdfStandard},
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
        "pdf-ua1" | "pdf/ua-1" | "pdfua1" => Ok(PdfStandard::PdfUa1),
        "pdf-a2b-ua1" | "pdf/a-2b+ua-1" | "pdfa2b-ua1" | "pdfa2bua1" => Ok(PdfStandard::PdfA2bUa1),
        "pdf-a3b-ua1" | "pdf/a-3b+ua-1" | "pdfa3b-ua1" | "pdfa3bua1" => Ok(PdfStandard::PdfA3bUa1),
        other => Err(format!(
            "unknown PDF standard {other:?}; expected default, pdf-a2b, pdf-a3b, pdf-a4, pdf-x4, pdf-ua1, pdf-a2b-ua1, or pdf-a3b-ua1"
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
    let Some(raw) = json.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((PdfOptions::default(), PdfMetadata::default()));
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
    Ok((opts, meta))
}

#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
mod bindings {
    use std::collections::BTreeMap;

    use wasm_bindgen::prelude::*;

    use super::{parse_font_role, parse_pdf_options_and_metadata_json};
    use crate::{
        ENGINE_VERSION, IR_SCHEMA_VERSION,
        font::FontBundle,
        layout::paginate_document,
        prepare_document, render_html_to_pdf_with_metadata,
        webpub::{parse_webpub_manifest, render_webpub_chapters_to_pdf},
    };

    /// Deterministic in-memory font bundle exposed to JavaScript / WebAssembly callers.
    #[wasm_bindgen]
    pub struct WasmFontBundle {
        inner: FontBundle,
    }

    #[wasm_bindgen]
    impl WasmFontBundle {
        /// Create an empty font bundle.
        #[wasm_bindgen(constructor)]
        pub fn new() -> Self {
            Self {
                inner: FontBundle::new(),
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
            let role = parse_font_role(role).map_err(|e| JsError::new(&e))?;
            let id = self
                .inner
                .add_font(role, bytes.to_vec(), face_index)
                .map_err(|e| JsError::new(&e.to_string()))?;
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
            let id = self
                .inner
                .add_named_font(family, weight, italic, bytes.to_vec(), face_index)
                .map_err(|e| JsError::new(&e.to_string()))?;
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
        let (pdf_opts, pdf_meta) = parse_pdf_options_and_metadata_json(options_json.as_deref())
            .map_err(|e| JsError::new(&e))?;
        let css_slices: Vec<&str> = extra_css
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .into_iter()
            .collect();
        let (_tree, pdf_bytes) =
            render_html_to_pdf_with_metadata(html, &css_slices, &fonts.inner, &pdf_opts, &pdf_meta)
                .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(pdf_bytes)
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
        let (pdf_opts, pdf_meta) = parse_pdf_options_and_metadata_json(options_json.as_deref())
            .map_err(|e| JsError::new(&e))?;
        let manifest =
            parse_webpub_manifest(manifest_json).map_err(|e| JsError::new(&e.to_string()))?;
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
        for item in &manifest.reading_order {
            let html = lookup(&item.url)
                .ok_or_else(|| JsError::new(&format!("missing chapter resource: {}", item.url)))?;
            chapters.push((item.url.clone(), html.clone()));
        }

        let (_tree, pdf_bytes) = crate::webpub::render_webpub_chapters_to_pdf_with_metadata(
            &manifest,
            &chapters,
            &resource_css,
            &fonts.inner,
            &pdf_opts,
            &pdf_meta,
        )
        .map_err(|e| JsError::new(&e.to_string()))?;
        Ok(pdf_bytes)
    }
}

#[cfg(all(feature = "wasm", target_arch = "wasm32"))]
pub use bindings::*;
